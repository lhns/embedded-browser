# E-paper support (design)

Roadmap node `plat-design-epaper`. Date: 2026-12-01, main at b165523. Design only: no code has changed. Decision record: [ADR 0012](../adr/0012-panel-pixel-format.md) (Proposed).

Today the engine draws dithered RGB565 to LCD panels (P4 1024x600 DSI, then S3 800x480). E-paper changes four things: the pixel format (gray levels or a small palette), the cost of an update (hundreds of ms to tens of seconds, with a visible flash on full refreshes), the absence of smooth motion, and power (the image stays without power). This document covers boards, drivers, the design, open owner questions and the work in chunks.

**Unmeasured:** S3 raster speed, PaperS3 refresh times, ghosting cadence, power figures and QEMU's peripheral coverage are not measured here. Every figure below is a vendor number or an estimate, and is marked that way.

## Short answer

- **First board: M5Stack PaperS3.** ESP32-S3R8 with 8 MB octal PSRAM, 960x540 16-gray ED047TC1 panel driven over 8-bit parallel, GT911 touch, BM8563 RTC with a power controller that switches the board off at 9.28 µA, and a battery in an enclosure. Both candidate drivers support it by name. Reasons are below.
- **Core:** `Browser` gains a pixel-format type parameter, `P: PanelPixel = Rgb565` (ADR 0012).
  - The strip cache, keyboard buffer and sink hold `P::Px`: `u16` for RGB565, `u8` for gray.
  - The RGB565 path stays the same code, so its goldens do not change.
  - Gray is `Gray<LEVELS>` with the same page-keyed 4x4 Bayer dither. Error diffusion is rejected.
- **Refresh:** the core labels each render as a navigation, a page flip or damage. A pure, host-tested `RefreshPolicy` in the core turns that into full or partial panel updates, with a full refresh against ghosting every N partials or K screens of area. The adapter maps that onto driver waveforms. The device loop renders only at rest. A tap gets instant feedback as a 1-bit highlight of the pressed box, drawn by the adapter without a raster.
- **Scrolling:** `ScrollMode::Page`: swipe to flip by a screen less an overlap, plus `page_up` and `page_down` for buttons. There is no drag-follow and no fling. The strip cache holds the previous and next page.
- **Animations:** `Motion::Snap`. Finite transitions resolve at their end state; infinite ones freeze. This is the e-paper case of the planned paint-fidelity setting.
- **Memory:** 8-bit strips make the S3 e-paper budget fit; RGB565 strips would not (budget table below).
- **Owner questions:** the driver (FastEPD, Apache-2.0, vs epdiy, LGPL-3.0), the use case to build first, and the board purchase.

## Research

### Boards

| Board | MCU, PSRAM | Panel | Gray / colour | Refresh (vendor figures) | Touch | Fit |
|---|---|---|---|---|---|---|
| **M5Stack PaperS3** (C139) [1] | ESP32-S3R8, 8 MB octal | 4.7" ED047TC1, 960x540, 8-bit parallel driven by the S3 (no IT8951) | 16 gray | not published for the PaperS3. The 260 ms (DU) and 450 ms (GC16) often quoted are for the older IT8951-based M5Paper [2] | GT911, INT on GPIO48 | **Recommended first board** |
| LilyGo T5 E-Paper S3 Pro (H752-01) [3] | ESP32-S3-WROOM-1, 8 MB OPI | 4.7" ED047TC1, 960x540, parallel | 16 gray | not published | GT911 (INT pin not stated) | Same panel, more parts: TPS65185 panel PMIC, PCA9535 expander, LoRa, GPS, BQ25896 and BQ27220. A good second board |
| LilyGo T5 4.7" S3 [4] | ESP32-S3R8, 8 MB OPI | 4.7" ED047TC1, 960x540, parallel | 16 gray | not published | touch IRQ on GPIO47, which cannot wake the chip unless GPIO10 is wired to GPIO47 [4] | Same panel; older board, GPL driver repo |
| LilyGo T5 4.7" (ESP32 V3, classic) [5] | ESP32 WROVER, 8 MB PSRAM of which 4 MB is mappable | 4.7" ED047TC1 | 16 gray | not published | optional cover | Out: classic ESP32 (see Inkplate) |
| Inkplate 6 / 6PLUS / 6FLICK / 10 / 5, 6COLOR [6][7] | ESP32 WROVER (classic), 4 MB usable (the 6PLUS module has 8 MB) | 800x600 to 1200x825 | 8 gray (3-bit), 1-bit fast mode | full 1.26-1.61 s, fast 0.12-0.64 s (6FLICK: 1.55 s / 0.23 s) | 6PLUS and 6FLICK: capacitive | **Out:** see below. 6COLOR is 7-colour ACeP, 600x448, 12 s full refresh [6] |
| Seeed reTerminal E1001 [8][9] | ESP32-S3, 8 MB PSRAM, 32 MB flash | 7.5" 800x480 | 4 gray (Seeed wiki; CNX says mono) | 2-5 s, partial yes | none (3 buttons) | Dashboard candidate later. Panel IC not stated |
| Seeed reTerminal E1002 [8][9] | ESP32-S3, 8 MB PSRAM | 7.3" 800x480, E Ink Spectra 6 (Seeed's wiki also calls it ACeP) | 6 colours | 15-20 s full, **no partial** | none | Colour dashboards only |
| Waveshare ESP32-S3 PhotoPainter [10] | ESP32-S3-WROOM-1-N16R8, 8 MB | 7.3" Spectra 6, 800x480 | 6 colours | 25 s full (vendor); a third-party example says 15-30 s, no partial [11] | none | Colour photo frame; no touch |
| Waveshare ESP32-S3-Touch-ePaper-1.54 [12] | ESP32-S3-PICO-1-N8R8, 8 MB | 1.54" (200x200 class) | 1-bit | full 2 s, partial 0.3 s | FT6336 | Too small for pages |
| M5Stack PaperColor (2026) [13] | ESP32-S3 | 4" Spectra 6 | 6 colours | not checked | not checked | Colour, later |

**Why Inkplate is out:**
- The ESP32 classic maps at most 4 MB of external RAM into its data address space; the rest needs himem bank switching [14]. 4 MB is the S3 tier's engine heap alone, before strips, driver buffers, Wi-Fi and the stack. Most Inkplates also have 4 MB of flash, under the S3 browser image (7.16 MiB, docs/plat/s3-qemu-browser.md).
- The classic ESP32 (LX6) is not a target in this repo: firmware builds for the P4 and the S3, and the Xtensa work in ADR 0007 is for the S3.
- The 6FLICK is the best-looking Inkplate for us (1024x758, touch, 0.23 s 1-bit updates), but these limits rule it out until Soldered ships an S3 or P4 version.

**Colour (Spectra 6, ACeP):** 15-30 s full refreshes with no partial update fit only a dashboard that wakes, draws and sleeps. None of these boards has touch. A `Palette6` format fits the same seam (ADR 0012) but is not in the first chunks.

**P4:** no P4 e-paper board was found. FastEPD has a `BB_PANEL_LILYGO_T5P4` profile [15], but no product page turned up, so it is unconfirmed. A P4 board would remove the memory pressure below.

**Sleep and touch wake:** on the S3 only GPIO0-21 are RTC GPIOs (ESP-IDF; not re-checked against the docs here, since docs.espressif.com did not fetch). The PaperS3's touch INT (GPIO48) and the T5 4.7 S3's (GPIO47) cannot wake the chip from deep sleep. The PaperS3 wakes from its 9.28 µA off state on the RTC alarm, the power button or the lift sensor [1]. Light sleep can wake on any GPIO, so wake on touch means light sleep.

### Drivers

| Driver | Licence | Boards | Partial / gray | ESP-IDF | Notes |
|---|---|---|---|---|---|
| **FastEPD** (bitbank2) [15] | **Apache-2.0**, on the ADR 0005 list | M5PaperS3, LilyGo T5 S3 Pro, epdiy V7 PCB, Inkplate 6PLUS/5v2/10, a T5P4 profile | 1, 2 and 4 bpp. Non-flashing `partialUpdate` **only in 1 and 2 bpp**: the source returns an error for 4 bpp ("Only supported in 1 and 2-bit mode (for now)"). 4 bpp gets `fullUpdate` with an optional rect (flashing) | `CMakeLists.txt` is an `idf_component_register` (requires `driver esp_timer esp_lcd`); Arduino code (`Wire`, `SPI`) sits behind `#ifdef ARDUINO`, with ESP-IDF I2C and GPIO otherwise, and there is an `examples/esp_idf`. C core under a C++ class | Has a `BB_PANEL_VIRTUAL` panel type (useful in QEMU). Keeps current and previous buffers. Active (pushed 2026-12-01) |
| **epdiy** (vroland) [16][17] | **LGPL-3.0** for the firmware (boards CC BY-SA, utilities MIT) | ED047TC1 boards incl. LilyGo T5 4.7 and T5 S3 Pro (`epd_board_v7`). M5 lists it for the PaperS3 | 4 bpp (16 gray, upper nibble), 1 bpp. Modes `GC16` (flashing), `GL16` (non-flashing), `DU` (1-bit), plus epdiy-only `WHITE_TO_GL16`. `epd_hl_update_area` updates a rect | ESP-IDF and Arduino | No PaperS3 board file in `src/board` (M5 pins an epdiy commit and M5GFX brings its own board setup; a forum post describes a fork needed for IDF 5.5.1 [21]). The high-level state allocates front and back framebuffers plus a 1-byte-per-pixel difference buffer in PSRAM (about 1 MB at 960x540); the 64 KB LUT option is in internal RAM. The built-in waveforms ignore temperature (tuned for 20-25 °C) |
| M5GFX [18] | MIT | M5 devices | via epdiy | ESP-IDF component | Its PaperS3 panel is `Panel_EPDiy`, so it is epdiy underneath and adds no licence-clean path |
| LilyGo-EPD47 [4] | GPL-3.0 | T5 4.7 | from epdiy | | Out: GPL |
| epd-waveshare (Rust) [19] | ISC, on the list | Waveshare SPI modules 1.54"-7.5", 7.3" 7-colour | partial on small modules only; no 7.5"/7.3" partial | embedded-hal, no_std | Fits SPI dashboards (E1001-class) later. Not for parallel panels |

**Licence:** epdiy is not on ADR 0005's allow list, and ADR 0008 requires a new ADR for any exception. It is a C component that cargo-deny never sees, but the policy still applies. In a public, fully rebuildable firmware the LGPL's relink duty is easy to meet. The cost is the exception, and that every downstream binary carries LGPL code. FastEPD is Apache-2.0 and needs no exception, but its non-flashing updates are 4-gray. This is owner question 1.

**QEMU:** Espressif's QEMU emulates a virtual RGB framebuffer panel (`esp_lcd_qemu_rgb`) and no e-paper or parallel e-paper timing [20]. This was not confirmed in the QEMU source. Neither driver's panel I/O can run there; FastEPD's virtual panel can.

## Design

### 1. Pixel format (ADR 0012)

The conversion from premultiplied RGBA to the panel format already happens in one place (`engine.rs`, `raster_at`, then `convert_row`, table-based since #41). Everything after it (`Strips`, `gather`, `render`, `render_raw`, the keyboard's buffer, `BACKGROUND`) handles opaque `u16`s. So the format is one concept with three consequences: how a row converts, what type a pixel is stored as, and what white is.

```rust
pub trait PanelPixel: 'static {
    type Px: Copy + Default + Send + 'static;  // u16 for Rgb565, u8 for gray and palettes
    const WHITE: Self::Px;                     // background and not-ready strips
    /// One row of premultiplied RGBA over white, dithered at page point (x0 + col, y).
    fn convert_row(rgba: &[u8], x0: u32, y: u32, out: &mut Vec<Self::Px>);
}
pub struct Rgb565;                     // today's convert_row, BAYER and tables, unchanged
pub struct Gray<const LEVELS: u8>;     // Px = u8: a level 0..LEVELS-1, 0 black
```

- **Type parameter, not a runtime enum.** `Browser<N, S = NoStore, H = NoScripts, P: PanelPixel = Rgb565>`, the pattern of `S` and `H`. A board uses one format, so one instance is compiled and there is no per-pixel branch. That matters on the S3 flash budget and the LCD raster path.
  - `Strips<P::Px>`, `gather` and the keyboard buffer become generic.
  - `render(&mut impl DrawTarget<Color = Rgb565>)` exists only for `P = Rgb565`.
  - `render_raw(&mut [P::Px], stride)` and `render_with(FnMut(Rect, &[P::Px]))`, made public as `render_px`, work for every format.
  - The LCD path's code and goldens stay the same.
  - A runtime enum would need either 2-byte strips for gray (rejected by the memory table below) or a byte store reinterpreted as `u16`, and a branch per row.
- **Gray is one byte per pixel, unpacked.** Damage rects start at any x, so packing to 2 or 4 bpp (nibble or crumb alignment) belongs to the adapter, which copies into the driver's own buffer anyway. Packed strips would halve or quarter their size (table below) but make every rect copy bit-shuffling. That optimisation is left out; the budget fits without it.
- **Luma and levels:** Y = (77 R + 150 G + 29 B) >> 8 on the sRGB values over white, then the Bayer threshold, then quantisation to `LEVELS`. All of it goes through one table per threshold, as `convert_row` does now (16 x 256 B). The panel's tone response is not linear, so a per-board level map (`LEVELS` entries, from the driver's 0x00-0xF0 values) is calibrated at the hardware gate, not guessed.
- **Dither: Bayer keyed on page coordinates, for every format.** This is the property the strip cache relies on: a strip, a damage rect and a blit of the same page point agree. Fixed boxes are keyed on screen coordinates, as now.
  - On e-paper it matters twice: a re-render of unchanged content gives identical pixels, so the driver's diff sends nothing. A press that restyles and a release that restyles back cost no visible update.
  - Error diffusion (Floyd-Steinberg) depends on scan order and on neighbours outside a damage rect. It breaks that agreement and makes every small change ripple into a visible refresh. Rejected for the page.
  - A palette (Spectra 6) may later want diffusion for photos. That would need image-only treatment in the painter and is out of scope.
- **Text stays sharp without special-casing.** At 16 levels and about 234 ppi, Bayer on anti-aliased glyph edges is barely visible. At 4 levels it is a light texture on edges only: black stays black and white stays white, exact as today.
  - Detecting text runs to skip their dither would need the painter to report what it drew (a Blitz paint change) and is not proposed.
  - Gray goldens at 4 and 16 levels (chunk E1) let the owner judge it. A blue-noise threshold matrix is a later option that keeps the page-keyed property.

### 2. Refresh model

Panel updates are slow, flash when full, and leave ghosts after partial updates. The core keeps producing damage rects; what it adds is why a render happened.

- **`FrameKind` on the render result:** `DamageRects` gains `kind()`, one of:
  - `Navigation`: the first render after a load, `back()` or `invalidate()`;
  - `Flip`: the scroll position changed, so the whole screen came from the strips;
  - `Damage`: rects within the screen.

  The engine already knows which applies (`full_out` in `Engine::render`).
- **`RefreshPolicy` in the core:** pure, ESP-free and host-tested; the simulator and the adapter share it. `policy.next(kind, &rects) -> Update`, where `Update` is `Full { flash }`, `Partial(rects)` or `None`.
  - Navigation and flips are whole-screen updates; damage is partial.
  - After `full_every` partials (default 8, a placeholder until the hardware gate) or `area_limit` screens of partial area (default 2.0), the next update is full and flashes.
  - Navigation flashes. A flip flashes only when the policy is due a full refresh anyway; otherwise it is a whole-screen non-flashing update. Whether that leaves too much ghost is measured at the hardware gate.
  - The adapter maps `Full` and `Partial` onto driver modes, at the one level count the strips hold.
    - epdiy at `Gray<16>`: `GC16` for flashing updates and `GL16` for the rest, by rect (`epd_hl_update_area`).
    - FastEPD at `Gray<4>`: 2 bpp throughout. A flashing update is `fullUpdate` (optionally with a rect); a non-flashing one is `partialUpdate`, which takes a row range, not a rect, so the adapter passes the rows the rects span and the driver diffs against its previous buffer. At `Gray<2>` it is the same with 1 bpp.
- **Render at rest.** On an LCD, rendering every tick is cheap and smooth. On e-paper each render that writes is a visible update, and the core redraws the full screen whenever a resource arrives (ADR 0003). So the e-paper device loop renders only when `is_idle()` holds and no input arrived for a settle time (about 200 ms), or when a load has run past a cap (about 3 s, to show progress).
  - This needs no core change: it is the loop's policy. The sim's e-paper mode and the firmware share it as a helper next to `RefreshPolicy`.
- **Tap feedback without waiting for the raster:**
  - `Browser::pressed_rect() -> Option<Rect>` gives the screen box of the element a touch went down on: the link or control the core's tap recogniser already hit-tests.
  - The adapter draws its outline, inverted in 1-bit, with the fastest waveform (DU or FastEPD 1 bpp), straight into the panel without a raster.
  - The adapter restores it: before drawing the highlight it saves the covered pixels from its packed copy of the screen, and puts them back on the next update, or after a timeout (about 500 ms) when the tap damaged nothing. The core never needs to resend that rect.

  This replaces showing `:active` styles, which cost a raster and a refresh each way. On the S3, a raster of a dashboard card could take seconds (unmeasured; the P4 estimate is 195-391 ms, docs/m1/p4-speed-estimate.md).
- **Keyboard:** the on-screen keyboard keeps working, since it renders into the same `P::Px` buffer. Each key press is a small partial update. Whether a 960x540 e-paper keyboard is usable is a hardware-gate question.

### 3. Scrolling

- `Config::scroll: ScrollMode`, either `Drag` (today, the default) or `Page { overlap: u16 }`.
  - In `Page`, a touch past `tap_slop` does not move the page. On release, a vertical swipe over about 1/8 of the screen flips by `height - overlap` (default overlap 1/10 of the screen) in the swipe's direction, clamped to the page.
  - There is no drag-follow and no fling: both are meaningless at e-paper rates.
  - `Browser::page_down()` and `page_up()` give buttons the same flip.
  - Tap zones (left or right third flips) are rejected: they collide with links and controls on the page.
- **Strip cache for whole pages:** `strip_margin = height - overlap`, so the window holds the previous page, the screen and the next page. `tick`'s prefetch already fills nearest-first in the scroll direction; in `Page` mode it fills the whole next page while idle.
  - A flip is then a blit from the strips plus one whole-screen update, with no raster on the critical path.
  - `scroll_raster_budget_us` (#41) only governs drag frames and has no effect in `Page`.

### 4. Animations and transitions

Blitz keeps the engine dirty while `doc.is_animating()` (`engine.rs`, after `resolve`), so an LCD redraws each frame of a CSS transition. On e-paper:
- `Config::motion: Motion`, either `Animate` (default) or `Snap`. Under `Snap`:
  - the engine resolves styles with the animation clock moved past the end of finite transitions and animations, so the end state is drawn once;
  - it does not re-arm `dirty` from `is_animating()`, so infinite animations (spinners) freeze where they are.

  How Stylo's animation timeline takes a forced time is to be checked in the chunk. If it cannot jump, the fallback is to wait for `!is_animating()` with an upper bound, then render.
- This is one case of the visible-simplification (paint-fidelity) setting being planned, which has no roadmap node yet. `Motion` should become that setting's motion axis, not a second switch. If the fidelity work lands first, the e-paper chunk uses its name.

### 5. Memory

PaperS3, 8 MB PSRAM, 960x540, 32-row bands, page mode with a 54-row overlap (strip margin 486). The window is 540 + 2 x 486 = 1512 rows, which is 48 bands rounded up, plus one: 49 bands of 30 720 px, about 1.5 M px.

| Item | RGB565 strips | Gray, 1 B/px (proposed) | Gray packed 4 bpp | Gray packed 2 bpp |
|---|---|---|---|---|
| Strip cache | 3.01 MB | **1.51 MB** | 0.75 MB | 0.38 MB |
| Keyboard while shown (960 x 208 rows) | 0.40 MB | 0.20 MB | | |
| Driver buffers (epdiy hl: 2 x 4 bpp + 1 B/px diff) | 1.04 MB | 1.04 MB | | |
| Driver buffers (FastEPD 4 bpp: current, previous; temp not counted; at 2 bpp half) | ~0.52 MB | ~0.52 MB | | |
| Engine heap, S3 tier | 4.0 MB | 4.0 MB | | |
| IDF, Wi-Fi, TLS, stacks in PSRAM (estimate, unmeasured) | ~0.8 MB | ~0.8 MB | | |
| **Total with epdiy** | **9.25 MB (over 8)** | **7.55 MB** | | |

- 1-byte gray strips fit with about 0.45 MB to spare under epdiy and about 1 MB under FastEPD. RGB565 strips do not fit at whole-page margins, which is why storage width follows the format (ADR 0012).
- If the margin is short, the fallback is a margin of one page ahead and none behind.
- **The gate:**
  - `heap-cap` gains an e-paper run: 960x540, `Gray<16>`, page margins, with the strip bytes tagged as now. The P4 caps of 12 and 18 MB do not apply.
  - The S3 tier (engine at most 4 MB) stays informational, as today. The e-paper device total is reported against a budget line of engine plus strips at most 5.5 MB (8 MB, less driver and IDF, less margin). It is informational too, until the hardware gate measures real PSRAM use.
  - Driver buffers are framebuffer-class memory owned by the adapter, like an LCD framebuffer, and are outside the gate.

### 6. Power

E-paper keeps its image with no power, so a dashboard can draw and sleep. Two modes, because deep sleep cannot wake on touch on these boards:

- **Dashboard (deep sleep):** the cycle is wake on the RTC alarm or the button, then Wi-Fi, `load`, tick until idle, render, one full refresh, and power-off or deep sleep. RAM is lost, so every wake is a cold start.
  - The engine already does what this needs: load, render and a `BlobStore` in flash that keeps cookies (logins) and the HTTP cache across power cycles.
  - New in the core: `Browser::refresh_hint() -> Option<Duration>` from `<meta http-equiv="refresh" content="N">`. The core does not read it today, and the firmware uses it to set the RTC alarm. Fallback: a board setting.
  - The driver's previous-frame buffer is lost too, so the first update after a wake is full and flashes. Saving the last packed frame to flash (130 KB at 2 bpp, 260 KB at 4 bpp) would allow a partial update after a wake. That is optional and costs flash wear (288 writes a day at a 5-minute period), so it is not in the first chunks.
  - The cold-start time (boot, Wi-Fi, load, raster) decides battery life. Measuring it is part of the hardware gate.
- **Interactive (light sleep):** between touches the chip light-sleeps with PSRAM retained (ESP-IDF default; to verify on the board). It wakes on the touch INT GPIO or on `next_wake()` (script timers, key repeat). Engine state survives, so nothing is re-rendered. The panel is powered off between updates (`epd_poweroff` or FastEPD's `bKeepOn = false`).

The engine needs no fast-resume mechanism: deep sleep is a cold start by design, and light sleep keeps everything.

### 7. Testing without hardware

- **Host goldens in the panel format:** `testpages/golden/epaper/` holds 8-bit grayscale PNGs of `Gray<16>` and `Gray<4>` renders (levels scaled to 0-255) at 960x540 for the corpus. They are generated by the existing golden test parameterised over `P`.
  - The LCD goldens must stay byte-identical; that is chunk E1's regression check.
  - A test also checks the dither agreement under `Gray`: a damage re-raster and a blit equal a full render.
- **Simulator e-paper mode** (`--panel epaper16|epaper4`): shows the gray output scaled to 0-255, through `RefreshPolicy` and the render-at-rest loop. It models:
  - latency: a full refresh flashes black then white, then shows the frame after a set delay; a partial update shows after a shorter delay;
  - ghosting: each partial update leaves a fraction of the previous pixel (say 10 %) that accumulates until the next full refresh;
  - a log of updates, so the policy and the loop can be tuned on the host.

  The model only shows what the policy does. It does not predict the panel; the hardware gate calibrates it.
- **QEMU:** neither driver's panel I/O runs there, but the rest of the S3 pipeline can.
  - `boards/s3-qemu-browser` (or an e-paper variant) is built with `Gray<16>` and an adapter that draws the gray frame onto QEMU's virtual RGB panel.
  - If FastEPD is chosen, the adapter goes through FastEPD's `BB_PANEL_VIRTUAL` buffers, which also exercises the packing and the driver's buffer handling.
  - What it measures: S3 instruction counts for a full frame at 960x540, a press and a flip, and PSRAM peaks, the way docs/m1/p4-speed-estimate.md did for the P4. It also compares screendumps with the gray goldens.
  - No S3 raster speed exists yet. It may decide whether e-paper browsing (not just dashboards) is usable on the S3.

### 8. API shape and the ESP boundary

- **Core (ESP-free, ADR 0001):** `PanelPixel`, `Rgb565`, `Gray<L>`, `FrameKind`, `RefreshPolicy`, `ScrollMode`, `Motion`, `pressed_rect`, `page_up` and `page_down`, and `refresh_hint`. Nothing in the core knows a waveform.
- **Format:** the format is a type parameter and not a Config field, because it fixes a type (ADR 0012). Behaviour switches (`scroll`, `motion`) go in `Config`, because they are runtime choices on the same type.
- **Adapter (`embedded-browser-esp`):** `EpdPanel` wraps the chosen driver (C component plus a small C shim, bound with bindgen in the board build). It does three things:
  - takes `render_px` rects of `u8` levels and packs them into the driver buffer;
  - applies the board's level map;
  - turns `RefreshPolicy` updates into waveform calls, and draws the press highlight.

  A trait over panel adapters is not needed: the policy and the format are already shared, and there is one adapter per driver.
- **Firmware:** `boards/m5-papers3` holds pins, power (PMS150G off, RTC alarm), GT911 on I2C (SDA 41, SCL 42, INT 48), and the deep and light sleep loops.

## Recommended first board: M5Stack PaperS3

- It has the most memory available on e-paper (8 MB octal PSRAM; P4 e-paper boards are not shipping) and a touch screen, so it can browse as well as show dashboards.
- Its 960x540 16-gray panel is the common ED047TC1: the same panel as the LilyGo T5 S3 Pro, so a second board costs no new core or adapter work.
- **Both drivers run it:** FastEPD by name (`BB_PANEL_M5PAPERS3`), and epdiy through the board setup that M5GFX supplies, since epdiy itself has no PaperS3 board file. So owner question 1 does not block buying it.
- It needs less bring-up than the T5 Pro: the panel is driven straight from the S3, without the T5 Pro's TPS65185 PMIC and PCA9535 expander, and without LoRa or GPS.
- It is a finished, enclosed device with battery, RTC alarm wake and a 9.28 µA off state, so the dashboard mode can be measured on it as built.
- **Known limit:** touch cannot wake it from deep sleep (GPIO48 is not an RTC GPIO), so interactive use runs on light sleep (Power, above).

## Owner questions

1. **Driver: FastEPD or epdiy?**
   - FastEPD is Apache-2.0, needs no licence exception and supports the PaperS3 and T5 Pro by name. Its non-ARDUINO build uses ESP-IDF drivers and ships an ESP-IDF example. Its non-flashing partial updates are 1 and 2 bpp only, by row range, so interactive pages render at `Gray<4>`.
   - epdiy is LGPL-3.0. It has no PaperS3 board file (we would port M5GFX's setup), and a community fork was needed for IDF 5.5.1. It gives non-flashing 16-gray partial updates (`GL16`) and is the most used driver for these panels. It needs an ADR 0008-style exception: a new ADR plus a note that firmware binaries carry LGPL code.
   - **Recommendation: FastEPD, at `Gray<4>`.** It needs no exception, and the format is a type parameter, so moving to `Gray<16>` and epdiy later touches only the adapter and one type. Judge the 4-level goldens (chunk E1) first. If they look too coarse, take epdiy and the exception.
2. **Which use case first: interactive browsing or sleeping dashboards?** Chunks E3 (page flip) and E7 (power) swap order depending on the answer. **Recommendation: interactive first.** It exercises the format, policy, flips and touch, and the dashboard mode is a thin loop over the same pieces. The S3 speed measurement (E5) may show browsing is too slow, and then dashboards come first.
3. **Buy a PaperS3 for an e-paper hardware gate (H-E)?** It would calibrate the refresh cadence, level map, waveform times and power, much as H1 does for the P4. **Recommendation: yes.** Everything before E6 runs without it.

## Chunks

Order and dependencies. E1, E2 and E3 touch the same core files (`lib.rs`, `engine.rs`), so they run in sequence. E4 and E5 can run in parallel after E2, and E6 needs owner question 1.

| Chunk | Content | Depends on | Done when |
|---|---|---|---|
| **E1 Pixel format** | `PanelPixel`, `Rgb565` (today's code moved behind the trait), `Gray<L>` (luma table, Bayer); `Browser<.., P = Rgb565>`; generic `Strips`, `gather`, keyboard buffer; `render_px`, generic `render_raw`; gray goldens at 4 and 16 levels, 960x540; an informational `heap-cap` e-paper run | | LCD goldens byte-identical; P4 speed baseline unchanged within noise (QEMU job); S3 image size gate (`budget.toml`) passes; gray goldens and a gray damage-equals-full test pass; clippy and the S3 and P4 firmware builds pass |
| **E2 Refresh model** | `FrameKind` on `DamageRects`; `RefreshPolicy` with tests; the render-at-rest helper; `pressed_rect`; `Motion::Snap` (transition end state, frozen infinite animations) | E1 | Host tests for the policy, the at-rest helper and pressed rects; a transition fixture renders its end state once under `Snap` |
| **E3 Page flip** | `ScrollMode::Page { overlap }`, swipe on release, `page_up` and `page_down`, prefetch of the whole next page, no fling in page mode | E2 | Scroll tests: a swipe flips by `height - overlap` and clamps; a tap still taps; a flip after idle is a blit with no raster; LCD drag tests unchanged |
| **E4 Simulator e-paper mode** | `--panel epaper16/epaper4` in `embedded-browser-sim`: gray view, `RefreshPolicy`, latency, flash and ghosting model, update log | E2 (E3 for flips) | The owner can browse the corpus in the sim and see flips, partial updates and ghosting cleared by full refreshes |
| **E5 S3 e-paper in QEMU** | S3 firmware variant at 960x540 `Gray<L>`, drawn onto QEMU's RGB panel (through FastEPD's virtual panel if chosen); instruction counts for full frame, press, flip; PSRAM peaks; a budget table in this doc | E1 (E3 for flip numbers) | Numbers committed as an estimate, as for the P4; screendump matches the gray golden |
| **E6 Driver, adapter, PaperS3 firmware** | Driver component (owner question 1) with a C shim and bindgen; `EpdPanel` (packing, level map, policy to waveforms, press highlight); `boards/m5-papers3` (pins, GT911, panel power); licence ADR if epdiy | E2, owner question 1 | Docker build of the board image passes; `deny` passes or the exception ADR is accepted; unverified on hardware until H-E |
| **E7 Power and dashboards** | `refresh_hint` from meta refresh (core); a deep-sleep dashboard loop (RTC alarm, power-off); a light-sleep interactive loop with touch-INT wake | E6 (core part only after E1) | Host test for `refresh_hint`; firmware builds; current draw measured at H-E |
| **H-E Hardware gate (owner)** | Flash the PaperS3: refresh times per mode, ghosting cadence (sets `full_every` and `area_limit`), level map, keyboard usability, cold-start time, sleep currents | E6 (E7 for power) | Measured numbers replace the placeholders in this doc and the policy defaults |
| Later | `Palette6` for Spectra 6 dashboards (E1002, PhotoPainter); packed strips if memory gets tight; saved last frame for partial updates after a wake; an SPI dashboard adapter over epd-waveshare (E1001-class) | E1, E6 | |

## Sources

Read directly: 1, 3, 4, 6, 7, 8, 10, 15-19 (pages or GitHub source). Seen only in search-result summaries, not opened: 2, 5, 9, 11-14, 20, 21.

1. M5Stack PaperS3 docs: https://docs.m5stack.com/en/core/papers3 and https://docs.m5stack.com/en/core/PaperS3
2. M5Paper (IT8951) EPD canvas modes: https://docs.m5stack.com/en/arduino/m5paper/epd_canvas
3. LilyGo T5 E-Paper S3 Pro: https://github.com/Xinyuan-LilyGO/T5S3-4.7-e-paper-PRO
4. LilyGo-EPD47 (GPL-3.0, touch wake note): https://github.com/Xinyuan-LilyGO/LilyGo-EPD47
5. LilyGo T5 4.7" ESP32 V3: https://www.tindie.com/products/lilygo/lilygo-t5-47-inch-e-paper-capacitive-touch-cover/
6. Inkplate features and comparison: https://inkplate.readthedocs.io/en/latest/features.html
7. Inkplate 6FLICK: https://docs.soldered.com/inkplate/6flick/overview/
8. Seeed reTerminal E series: https://wiki.seeedstudio.com/reterminal_e10xx_main_page/
9. CNX Software on E1001/E1002: https://www.cnx-software.com/2025/09/06/reterminal-e1001-e1002-esp32-s3-monochrome-color-epaper-displays/
10. Waveshare ESP32-S3 PhotoPainter: https://docs.waveshare.com/ESP32-S3-PhotoPainter
11. esp_epaper PhotoPainter example: https://components.espressif.com/components/tuanpmt/esp_epaper/versions/2.0.0/examples/esp32s3_photopainter
12. Waveshare ESP32-S3-ePaper-1.54: https://docs.waveshare.com/ESP32-S3-ePaper-1.54
13. M5Stack PaperColor: https://www.cnx-software.com/2026/05/15/m5stack-papercolor-esp32-s3-devkit-features-4-inch-e-ink-spectra-6-color-display/
14. ESP32 PSRAM mapping limit (Espressif FAQ): https://docs.espressif.com/projects/esp-faq/en/latest/software-framework/storage/psram.html
15. FastEPD (Apache-2.0; `src/FastEPD.h`, `src/FastEPD.inl` `bbepPartialUpdate`, `CMakeLists.txt`): https://github.com/bitbank2/FastEPD and its wiki
16. epdiy (LGPL-3.0): https://github.com/vroland/epdiy
17. epdiy API (draw modes, high-level API, buffers): https://epdiy.readthedocs.io/en/latest/api.html
18. M5GFX (MIT; `src/lgfx/v1/panel/Panel_EPDiy.hpp`): https://github.com/m5stack/M5GFX
19. epd-waveshare (ISC): https://github.com/caemor/epd-waveshare
20. ESP-IDF QEMU guide (virtual RGB panel): https://docs.espressif.com/projects/esp-idf/en/latest/esp32s3/api-guides/tools/qemu.html
21. PaperS3 with ESPHome on ESP-IDF 5.5.1 (epdiy fork): https://community.home-assistant.io/t/m5stack-papers3-esphome-working-with-esp-idf-5-5-1-epdiy-fork/956107
