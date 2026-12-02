# E-paper support (design)

Roadmap node `plat-design-epaper`. Date: 2026-12-01, main at b165523; revised the same day after the owner's answers. Chunks E1 (pixel formats), E2 (panel trait and refresh model), E3 (page flip) and E4 (simulator panel) are built (2026-12-02); the rest is design. Decision records:
- [ADR 0012](../adr/0012-panel-pixel-format.md): the pixel format (Accepted, built in E1);
- [ADR 0013](../adr/0013-panel-backend-trait.md): the panel backend trait (Accepted, built in E2).

Today the engine draws dithered RGB565 to LCD panels (P4 1024x600 DSI, then S3 800x480). E-paper changes four things:
- the pixel format: gray levels or a small palette;
- the cost of an update: hundreds of ms to tens of seconds, with a visible flash on full refreshes;
- motion: nothing moves smoothly;
- power: the image stays without power.

**Unmeasured:** S3 raster speed, PaperS3 refresh times, ghosting cadence, power figures and QEMU's peripheral coverage are not measured here. Every figure below is a vendor number, a figure read from driver source, or an estimate, and is marked that way.

**Naming:** pixel formats use embedded-graphics' types and names (embedded-graphics-core 0.4.1, in the lock file):
- `BinaryColor` is 2 levels; `Off` is black, as embedded-graphics' default conversions assume;
- `Gray2` is 2 bits, 4 levels;
- `Gray4` is 4 bits, 16 levels;
- `Rgb565` stays as it is.

"Levels" always means the count of gray shades.

## Short answer

- **First board: M5Stack PaperS3.** ESP32-S3R8 with 8 MB octal PSRAM, a 960x540 16-gray ED047TC1 panel on 8-bit parallel, GT911 touch, a BM8563 RTC with a power controller that switches the board off at 9.28 µA, and a battery in an enclosure. No board is bought for now (owner, 2026-12-01).
- **Pixel format (ADR 0012):** `Browser<.., P: PanelPixel = Rgb565>`, where `P` is an embedded-graphics colour type.
  - The strip cache, keyboard buffer and row sink hold `P::Px`: `u16` for `Rgb565`, `u8` for `Gray2`, `Gray4` and `BinaryColor`.
  - The RGB565 path stays the same code, so its goldens do not change.
  - Every format uses the page-keyed 4x4 Bayer dither. Error diffusion is rejected.
- **Panel backends (ADR 0013):** a `Panel` trait in the core, ESP-free. It has four parts:
  - `write` takes rows of a rect in `P::Px`, straight into the backend's frame buffer;
  - `start_refresh` takes an area (whole screen or rects) and whether to flash, and returns at once;
  - `busy` is a non-blocking poll;
  - `caps` returns `PanelCaps`: partial shape (none, rows or rects) for this format, refresh times, ghost budget and buffer bytes.

  `RefreshPolicy` reads the caps. The backends:
  - `EspLcdPanel` (LCD, QEMU golden);
  - the simulator (the second real backend);
  - FastEPD, the default e-paper backend (Apache-2.0), compile-only until hardware;
  - epdiy, an optional backend that stays out of tree for now (LGPL-3.0);
  - an SPI backend later.
- **Rust drivers for parallel panels exist but are unusable here:** `lilygo-epd47`, `lilygo-t5s3paperpro` and `epdpi` are all GPL-3.0 (crates.io metadata), so none passes ADR 0005. So the parallel backends wrap C drivers.
- **Refresh:** each render is labelled navigation, flip or damage. The policy, from the caps, decides the area, whether it flashes, and when a full refresh clears ghosting. The device loop renders only at rest. A tap gets an instant 1-bit highlight of the pressed box, drawn by the backend.
- **Scrolling:** `ScrollMode::Page`: swipe or buttons flip by a screen less an overlap. No drag-follow, no fling. The strip cache holds the previous and next page.
- **Animations:** snap to the end state: `Config::paint_quality = PaintQuality::Simplified` (ADR 0015), not a second switch.
- **Memory:** 8-bit strips fit in 8 MB with either C driver; RGB565 strips do not. The budget is per backend (table below).
- **Owner answers (2026-12-01):**
  - an abstraction with backends, FastEPD the default;
  - interactive browsing first;
  - no PaperS3 now: the hardware gate is parked, and the firmware chunks are planned but blocked, apart from compile-only and QEMU checks.

## Research

### Boards

| Board | MCU, PSRAM | Panel | Gray / colour | Refresh (vendor figures) | Touch | Fit |
|---|---|---|---|---|---|---|
| **M5Stack PaperS3** (C139) [1] | ESP32-S3R8, 8 MB octal | 4.7" ED047TC1, 960x540, 8-bit parallel driven by the S3 (no IT8951) | 16 gray | not published for the PaperS3. The 260 ms (DU) and 450 ms (GC16) often quoted are for the older IT8951-based M5Paper [2] | GT911, INT on GPIO48 | **Recommended first board** |
| LilyGo T5 E-Paper S3 Pro (H752-01) [3] | ESP32-S3-WROOM-1, 8 MB OPI | 4.7" ED047TC1, 960x540, parallel | 16 gray | not published | GT911 (INT pin not stated) | Same panel, more parts: TPS65185 panel PMIC, PCA9535 expander, LoRa, GPS, BQ25896 and BQ27220. A good second board |
| LilyGo T5 4.7" S3 [4] | ESP32-S3R8, 8 MB OPI | 4.7" ED047TC1, 960x540, parallel | 16 gray | not published | touch IRQ on GPIO47, which cannot wake the chip unless GPIO10 is wired to GPIO47 [4] | Same panel; older board |
| LilyGo T5 4.7" (ESP32 V3, classic) [5] | ESP32 WROVER, 8 MB PSRAM of which 4 MB is mappable | 4.7" ED047TC1 | 16 gray | not published | optional cover | Out: classic ESP32 (see Inkplate) |
| Inkplate 6 / 6PLUS / 6FLICK / 10 / 5, 6COLOR [6][7] | ESP32 WROVER (classic), 4 MB usable (the 6PLUS module has 8 MB) | 800x600 to 1200x825 | 8 gray (3-bit), 1-bit fast mode | full 1.26-1.61 s, fast 0.12-0.64 s (6FLICK: 1.55 s / 0.23 s) | 6PLUS and 6FLICK: capacitive | **Out:** see below. 6COLOR is 7-colour ACeP, 600x448, 12 s full refresh [6] |
| Seeed reTerminal E1001 [8][9] | ESP32-S3, 8 MB PSRAM, 32 MB flash | 7.5" 800x480 | 4 gray (Seeed wiki; CNX says mono) | 2-5 s, partial yes | none (3 buttons) | SPI dashboard candidate later. Panel IC not stated |
| Seeed reTerminal E1002 [8][9] | ESP32-S3, 8 MB PSRAM | 7.3" 800x480, E Ink Spectra 6 (Seeed's wiki also calls it ACeP) | 6 colours | 15-20 s full, **no partial** | none | Colour dashboards only |
| Waveshare ESP32-S3 PhotoPainter [10] | ESP32-S3-WROOM-1-N16R8, 8 MB | 7.3" Spectra 6, 800x480 | 6 colours | 25 s full (vendor); a third-party example says 15-30 s, no partial [11] | none | Colour photo frame; no touch |
| Waveshare ESP32-S3-Touch-ePaper-1.54 [12] | ESP32-S3-PICO-1-N8R8, 8 MB | 1.54" (200x200 class) | 1-bit | full 2 s, partial 0.3 s | FT6336 | Too small for pages |
| M5Stack PaperColor (2026) [13] | ESP32-S3 | 4" Spectra 6 | 6 colours | not checked | not checked | Colour, later |

**Why Inkplate is out:**
- The ESP32 classic maps at most 4 MB of external RAM into its data address space; the rest needs himem bank switching [14]. 4 MB is the S3 tier's engine heap alone, before strips, driver buffers, Wi-Fi and the stack.
- Most Inkplates also have 4 MB of flash, under the S3 browser image (7.16 MiB, docs/plat/s3-qemu-browser.md).
- The classic ESP32 (LX6) is not a target in this repo: firmware builds for the P4 and the S3, and the Xtensa work in ADR 0007 is for the S3.
- The 6FLICK is the best-looking Inkplate for us (1024x758, touch, 0.23 s 1-bit updates), but these limits rule it out until Soldered ships an S3 or P4 version.

**Colour (Spectra 6, ACeP):** 15-30 s full refreshes and no partial update fit only a dashboard that wakes, draws and sleeps, and none of these boards has touch. embedded-graphics has no 6-colour palette type, so a `Palette6` format would be the one colour type we define. It fits ADR 0012's seam but is not in the first chunks.

**P4:** no P4 e-paper board was found. FastEPD has a `BB_PANEL_LILYGO_T5P4` profile [15], but no product page turned up, so it is unconfirmed. A P4 board would remove the memory pressure below.

**Sleep and touch wake:** on the S3 only GPIO0-21 are RTC GPIOs (ESP-IDF; not re-checked here, since docs.espressif.com did not fetch). So the PaperS3's touch INT (GPIO48) and the T5 4.7 S3's (GPIO47) cannot wake the chip from deep sleep. The PaperS3 wakes from its 9.28 µA off state on the RTC alarm, the power button or the lift sensor [1]. Light sleep can wake on any GPIO, so wake on touch means light sleep.

### Drivers

| Driver | Licence | Panels / boards | Partial and gray | Platform | Buffers and notes |
|---|---|---|---|---|---|
| **FastEPD** (bitbank2) [15] | **Apache-2.0**, on the ADR 0005 list | parallel: M5PaperS3, LilyGo T5 S3 Pro, epdiy V7 PCB, Inkplate 6PLUS/5v2/10, a T5P4 profile | 1, 2 and 4 bpp. The non-flashing `partialUpdate` takes a **row range** and works **only at 1 and 2 bpp**: the source rejects 4 bpp ("Only supported in 1 and 2-bit mode (for now)"). `fullUpdate` (flashing) takes an optional rect at any depth | ESP-IDF component (`idf_component_register`, requires `driver esp_timer esp_lcd`). Arduino code sits behind `#ifdef ARDUINO`, and there is an `examples/esp_idf` | From the source:<ul><li>`pCurrent` is w·h/2 (4 bpp; at 1 and 2 bpp its second half holds the previous image);</li><li>`pTemp` is w·h/4;</li><li>plus a DMA line buffer.</li></ul>That is 0.39 MB at 960x540.<ul><li>C-callable: compiled as C, `FastEPD.h` pulls the whole library in inline. Some entry points (`bbepPartialUpdate`) are `static`, so a one-file C shim exports them.</li><li>Updates run every pass from the calling task (blocking).</li><li>Its `BB_PANEL_VIRTUAL` returns from init before the refresh buffers are set up, so it covers drawing and packing only.</li></ul> |
| **epdiy** (vroland) [16][17] | **LGPL-3.0** (boards CC BY-SA, utilities MIT) | parallel: ED047TC1 boards incl. LilyGo T5 4.7 and T5 S3 Pro (`epd_board_v7`). No PaperS3 board file in `src/board`: M5 pins an epdiy commit and M5GFX brings its own board setup; a forum post describes a fork for IDF 5.5.1 [21] | 4 bpp (16 gray, upper nibble) and 1 bpp. `GC16` (flashing), `GL16` (non-flashing), `DU` (1-bit). `epd_hl_update_area` takes a **rect** | ESP-IDF and Arduino | The high-level state holds a front and a back framebuffer (4 bpp) and a 1-byte-per-pixel difference buffer: 1.04 MB at 960x540. The 64 KB LUT option sits in internal RAM, and the built-in waveforms ignore temperature. Blocking behaviour is from its API docs only |
| M5GFX [18] | MIT | M5 devices | its PaperS3 panel is `Panel_EPDiy` | ESP-IDF component | epdiy underneath: no licence-clean path |
| LilyGo-EPD47 [4] | GPL-3.0 | T5 4.7 | from epdiy | | Out: GPL |
| `lilygo-epd47` (Rust) [22] | GPL-3.0 | T5 4.7 S3 | | esp-hal (bare metal), embedded-graphics-core | Out: GPL, and not ESP-IDF std (ADR 0001) |
| `lilygo-t5s3paperpro` (Rust) [22] | GPL-3.0 | T5 S3 Pro | | not checked | Out: GPL |
| `epdpi` (Rust) [22] | GPL-3.0-only | ED047TC1 on M5 PaperDIY and T5 4.7 S3 | | embedded-hal 1.0, no_std | Out: GPL. Its HAL fit was not checked further |
| epd-waveshare (Rust) [19] | ISC | Waveshare SPI modules 1.54"-7.5", 7.3" 7-colour | partial on small modules only | embedded-hal, no_std | SPI backend later. Its `WaveshareDisplay` trait has `update_frame`, `update_partial_frame(x, y, w, h)`, `display_frame`, `set_lut(Option<RefreshLut>)` and a blocking `wait_until_idle` (docs.rs; `RefreshLut` and `QuickRefresh` were not opened) |
| `epdsi` (Rust) [22] | MIT OR Apache-2.0 | SPI controllers (SSD168x, UC81xx and others) | | embedded-hal 1.0, no_std | Another SPI option |
| `it8951` (Rust) [22] | MIT | IT8951 controller boards (the old M5Paper is ESP32 classic) | | | Not for our boards |
| `esp_epaper` (registry, dzarda7) [23] | not checked | SPI e-paper through `esp_lcd` | | ESP-IDF 6.0 or newer | No ED047TC1 descriptor (search summary only, not opened), and the repo is on IDF 5.5.5. So `EspLcdPanel` cannot already cover the PaperS3 |

**Licence and why epdiy stays out of tree:**
- epdiy is not on ADR 0005's allow list, and ADR 0008 requires a new ADR for any exception.
- cargo-deny cannot see a C component, so the policy has to hold by what is committed: a committed epdiy binding would already be the licence decision.
- So the epdiy backend is designed (the trait is checked against its API below) but not written. Whoever adds it, behind a Cargo feature that is off by default, writes the exception ADR in the same change.
- FastEPD needs no exception.

## Design

### 1. Pixel format (ADR 0012)

The conversion from premultiplied RGBA to the panel format happens in one place: `engine/render.rs`, `raster_at`, then `convert_row`, table-based since #41. Everything after it (`Strips`, `gather`, `render`, `render_raw`, the keyboard buffer, `BACKGROUND`) handles opaque `u16`s. So the format is one concept with three consequences: how a row converts, what type a stored pixel is, and what white is.

```rust
pub trait PanelPixel: PixelColor + 'static {   // implemented by the core for embedded-graphics types
    type Px: Copy + Default + Send + 'static;  // u16 for Rgb565, u8 (the gray level, 0 black) for gray
    const WHITE: Self::Px;
    /// One row of premultiplied RGBA over white, dithered at page point (x0 + col, y).
    fn convert_row(rgba: &[u8], x0: u32, y: u32, out: &mut Vec<Self::Px>);
    fn color(px: Self::Px) -> Self;            // added in E1, for render(DrawTarget); the trait is sealed
}
// impls: Rgb565 (today's convert_row, BAYER and tables), Gray4, Gray2, BinaryColor
```

- **Type parameter, not a runtime enum.** `Browser<N, S = NoStore, H = NoScripts, P: PanelPixel = Rgb565>`, the pattern of `S` and `H`.
  - A board uses one format, so one instance is compiled and there is no per-pixel branch. That matters on the S3 flash budget and the LCD raster path.
  - `Strips<P::Px>`, `gather` and the keyboard buffer become generic.
  - A runtime enum would need either 2-byte gray strips (rejected by the memory table) or bytes reinterpreted as `u16`, plus a branch per row.
- **Output:**
  - The fast path is row slices, `&[P::Px]` per rect: `render_raw(&mut [P::Px], stride)` and `Panel::write` (ADR 0013).
  - `render(&mut impl DrawTarget<Color = P>)` is a convenience. It now works for every format because `P` is the embedded-graphics colour; `fill_contiguous` is per pixel.
- **Gray is one byte per pixel, unpacked.** Damage rects start at any x. Packing to the driver's 1, 2 or 4 bpp, with its nibble order, belongs to the backend's `write`, which packs straight into the driver's own buffer. There is no second full frame in our code. Packed strips would save memory but make every rect copy bit-shuffling; they are left out because the budget fits without them.
- **Luma and levels:** Y = (77 R + 150 G + 29 B) >> 8 on the sRGB values over white, then the Bayer threshold, then quantisation to the format's levels. It runs from one table per threshold, as `convert_row` does now. The panel's tone response is not linear, so a per-board level map (one entry per level, into the driver's values) is calibrated on hardware, not guessed.
- **Dither: Bayer keyed on page coordinates, for every format.** It is what the strip cache relies on: a strip, a damage rect and a blit of the same page point agree. Fixed boxes are keyed on screen coordinates, as now.
  - On e-paper the property matters twice. A re-render of unchanged content gives identical pixels, which the driver's diff skips. So a press that restyles and a release that restyles back cost no visible update.
  - Error diffusion depends on scan order and on neighbours outside a damage rect, which breaks the agreement and makes every small change ripple into a refresh. It is rejected for page content.
- **Text stays sharp without special-casing.** At 16 levels and about 234 ppi, Bayer on anti-aliased glyph edges is barely visible. At 4 levels it is a light texture on edges; black and white stay exact.
  - Detecting text runs would need a Blitz paint change and is not proposed.
  - Gray goldens at `Gray4` and `Gray2` let the owner judge it.

### 2. Panel backends (ADR 0013)

The core already defines the traits its adapters implement (`Net`, `BlobStore`, `ScriptHost`). The panel joins them, ESP-free (ADR 0001), so that `RefreshPolicy`, the simulator and the ESP backends share one shape.

```rust
pub trait Panel {
    type Format: PanelPixel;        // Rgb565, Gray4, Gray2 or BinaryColor
    type Error;
    fn caps(&self) -> &PanelCaps;
    /// Rows of `rect` into the panel's frame: the driver's buffer, or the LCD.
    /// Never called while busy(). On e-paper nothing is visible until a refresh covers it.
    fn write(&mut self, rect: Rect, px: &[<Self::Format as PanelPixel>::Px]) -> Result<(), Self::Error>;
    /// Start making the written frame visible over `area`; returns at once. A no-op on an LCD.
    fn start_refresh(&mut self, area: Area<'_>, flash: bool) -> Result<(), Self::Error>;
    /// A refresh or a queued transfer still runs: no write, no new refresh.
    fn busy(&mut self) -> bool;
}
pub enum Area<'a> { Screen, Rects(&'a [Rect]) }
pub enum Shape { Screen, Rows, Rects }   // Rows: one span of full-width rows

pub struct PanelCaps {
    pub kind: PanelKind,           // Lcd (visible on write) or Epaper (visible on refresh)
    pub partial: Option<Shape>,    // non-flashing refresh for Self::Format; None: every refresh flashes
    pub flash_area: Shape,         // what a flashing refresh accepts
    pub refresh_ms: RefreshMs,     // flash, full (non-flashing), partial: estimates until measured
    pub ghost: Option<GhostBudget>,// { partials, screens } before a flashing full refresh is due
    pub buffer_bytes: usize,       // frame memory the backend owns, for the budget
}
// PanelCaps::lcd(buffer_bytes) for LCDs
```

- **Contracts:**
  - Nothing is written while `busy()`, because the driver reads the buffer we write into.
  - Every written rect is covered by a later refresh, or the buffer and the panel drift.
  - `write` gets row slices: the fast path. Per-pixel drawing is only the `DrawTarget` convenience.
- **Non-blocking, ADR 0003:**
  - Both C drivers run an update from the calling task until it ends, up to seconds. FastEPD does so per its source; for epdiy this is from its API docs.
  - So their backends run the driver call on a panel task pinned to the second core. `start_refresh` hands the call over, and `busy()` reads a flag.
  - `tick`, timers and touch keep running on the DOM thread.
  - The same `busy()` gives LCDs what defect `plat-defect-esp-spi-bounce` needed: SPI and I80 panel IO queue the transfer, and the bounce buffer must not be reused until it is done. Built in E2: `EspLcdPanel::with_panel_io(io)` registers the IO's `on_color_trans_done`, which clears an in-flight flag set before each `draw_bitmap`; `busy()` reads it, and the next chunk of a `write` refills the bounce buffer only once it is clear (yielding, at most a second). RGB, DSI and QEMU panels copy on `draw_bitmap` and are never busy. The QEMU golden covers that synchronous path; the queued path is compile-checked only.
- **The core side:** `Browser::present(&mut impl Panel<Format = P>) -> Result<Presented, E>` runs in four steps:
  1. return `Deferred { retry_ms }` if the panel is busy, or, on e-paper, if the page is not at rest;
  2. render the damage through `write`;
  3. ask `RefreshPolicy` for the update;
  4. call `start_refresh`.

  The LCD loop can keep calling `render` or switch to `present`. For `Rgb565` both use static dispatch, so the goldens stay byte-identical and the P4 speed gate must pass.
- **`RefreshPolicy` reads the caps:**
  - `Lcd`: every write is visible, so no refresh logic and no at-rest wait.
  - `partial: None` (Spectra 6, or FastEPD at `Gray4`): every update is a flashing one, over the smallest `flash_area` the backend accepts.
  - `partial: Rows` (FastEPD at `Gray2` or `BinaryColor`): the rects of an update become one row span, and the ghost budget counts full-width rows.
  - `partial: Rects` (epdiy `GL16` at `Gray4`): rects as they are.
  - A flashing full refresh is due after `ghost.partials` partials or `ghost.screens` screens of partial area, and at every navigation. A flip is a whole-screen non-flashing update unless a full refresh is due. Policy and counting are split (`decide`, then `record` once `start_refresh` succeeded), so a failed refresh does not count.
  - The defaults come from the backend's caps and are placeholders until hardware.
- **Backends:**

| Backend | Where | Format | Caps | Testable now |
|---|---|---|---|---|
| `EspLcdPanel` | embedded-browser-esp (exists) | `Rgb565` | `Lcd`; `busy` per transfer | QEMU golden (s3-qemu-browser) |
| Simulator panel | embedded-browser-sim | any | profiles: `lcd`, `fastepd` (Rows at `Gray2`, None at `Gray4`), `epdiy` (Rects at `Gray4`), `spectra` (None) | host; the second real backend (chunk E4) |
| `FastEpdPanel` | embedded-browser-esp, feature `fastepd` | `Gray2` (default), `BinaryColor`; `Gray4` flash-only | as above; `buffer_bytes` 0.39 MB | compile-only. QEMU through `BB_PANEL_VIRTUAL` covers packing only |
| `EpdiyPanel` | out of tree until someone enables feature `epdiy` (with its licence ADR) | `Gray4`, `BinaryColor` | Rects; 1.04 MB | not written |
| SPI backend | later, over epd-waveshare or epdsi | `BinaryColor`, `Gray2` | per controller; frame in controller RAM | later |

- **Checked against epdiy on paper**, so the trait is not FastEPD-shaped:
  - `write` packs into `epd_hl_get_framebuffer()`;
  - `start_refresh(Rects, false)` becomes `epd_hl_update_area(GL16)` per rect;
  - `start_refresh(Screen, true)` becomes `epd_hl_update_screen(GC16)`;
  - `busy` reads the panel task's flag.
- **Checked against epd-waveshare:**
  - `write` matches `update_partial_frame(x, y, w, h)` into controller RAM;
  - `start_refresh` matches `set_lut` plus `display_frame`;
  - `busy` reads the BUSY pin instead of the crate's blocking `wait_until_idle`.

  We copy the shape, not the crate.

### 3. Refresh model

- **`FrameKind` on the render result** (`DamageRects::kind()`): `Navigation` (a new document since the last render, by Blitz's document id), `Flip` (the scroll changed) or `Damage`. A full redraw of the same page and scroll (an image or stylesheet arrived, `invalidate`) is `Damage`, so it does not flash.
- **Render at rest.** The core redraws the full screen whenever a resource arrives (ADR 0003), and on e-paper each render that writes is a visible update. So `present` on e-paper waits for either of two things: `is_idle()` with no touch, key or text input for `SETTLE_MS` (200 ms), or a page busy loading for `PROGRESS_MS` (3 s) since it started or since the last frame, to show progress.
- **Tap feedback without a raster:**
  - `Browser::pressed_rect() -> Option<Rect>` gives the screen box of the element a touch went down on: Blitz's hit, walked up to a link (`a` or `area` with `href`), form control, `label`, `summary` or element with `onclick`, clipped to the viewport (fixed boxes at their screen place). Only while the finger is down and still a tap: not after a drag or release, and not for a touch that stopped a fling.
  - The backend saves those pixels from its buffer and draws an inverted 1-bit outline with its fastest mode. FastEPD does this through a 1 bpp partial; epdiy through `DU`.
  - It restores the pixels on the next update, or after about 500 ms if the tap damaged nothing.
  - This replaces drawing `:active` styles. On the S3 their raster could take seconds (unmeasured; the P4 estimate for a dashboard card is 195-391 ms, docs/m1/p4-speed-estimate.md).
- **Keyboard:** the on-screen keyboard renders into the same `P::Px` buffer, and each key press is a small partial update. Whether it is usable at e-paper rates is a hardware question.

### 4. Scrolling

Built in E3:
- `Config::scroll: ScrollMode`, either `Drag` (the default, unchanged) or `Page { overlap: u16 }`; `ScrollMode::page(height)` gives the default overlap, a tenth of the screen.
  - In `Page`, a touch past `tap_slop` does not move the page; it still cancels the press (no click, no `:active`). On release, a swipe that is more vertical than sideways and at least 1/8 of the screen flips by `Config::page_step()`, `height - overlap`, clamped to the page. The last flip stops at the end of the page, so the one back is a whole step from there.
  - There is no drag-follow and no fling.
  - `Browser::page_down()` and `page_up()` serve buttons. They work in `Drag` too, by the screen less a tenth. Both count as input for `present`'s rest wait, as a touch does.
  - A flip changes the scroll, so the render is `FrameKind::Flip` and the policy refreshes the whole screen without a flash (unless a full refresh is due).
  - Tap zones are rejected: they collide with links and controls.
- **Strip cache for whole pages:** `Config::cache_margin()` is `height - overlap` in `Page` (`strip_margin` is not used), so the window holds the previous page, the screen and the next page, and `strip_cache_bytes()` bounds it.
  - Prefetch fills the window while idle, so a flip after idle is a blit plus one whole-screen update, with no raster on the critical path (tested by the raster counter).
  - `scroll_raster_budget_us` (#41) governs drag frames only and has no effect in `Page`.
  - `heap-cap`'s e-paper run now sets `Page { overlap: 54 }` instead of the equal margin by hand.

### 5. Animations and transitions

Built in E2 as the motion axis of the paint-fidelity setting (ADR 0015), not a second switch: `Config::paint_quality = PaintQuality::Simplified`. Its user-agent sheet sets `transition: none` and `animation: none` with `!important`, so a style change is drawn once in its end state, Blitz never reports `is_animating()`, and the engine is not re-armed dirty. Tested on the effects page: a press on the transition tile is one written frame under `Simplified` and more than five under `Exact`.

- **Limit:** `animation: none` shows the element's own style, which is what a finite animation ends on, except with `animation-fill-mode: forwards` or `both`, whose last keyframe is not shown. Moving Stylo's animation clock past the end instead was not tried.
- On e-paper `Simplified` also drops shadows, which costs most on gray panels anyway; a board that wants shadows but no motion would need a split of the setting, which no board needs now.

### 6. Memory, per backend

PaperS3, 8 MB PSRAM, 960x540, 32-row bands, page mode with a 54-row overlap (strip margin 486). The strip window is 540 + 2 x 486 = 1512 rows, which rounds up to 48 bands, plus one: 49 bands of 30 720 px.

| Item | FastEPD, 1 B/px strips | epdiy, 1 B/px strips | epdiy, RGB565 strips (for comparison) |
|---|---|---|---|
| Strip cache | 1.51 MB | 1.51 MB | 3.01 MB |
| Keyboard while shown (960 x 208) | 0.20 MB | 0.20 MB | 0.40 MB |
| Backend buffers (`PanelCaps::buffer_bytes`) | 0.39 MB (source: w·h/2 + w·h/4) | 1.04 MB (2 x 4 bpp + 1 B/px diff) | 1.04 MB |
| Engine heap, S3 tier | 4.0 MB | 4.0 MB | 4.0 MB |
| IDF, Wi-Fi, TLS, stacks in PSRAM (estimate) | ~0.8 MB | ~0.8 MB | ~0.8 MB |
| **Total** | **6.90 MB** | **7.55 MB** | **9.25 MB, over 8** |

- `write` packs into the driver's buffer, so no backend adds a second full frame of ours.
- **The gate:**
  - `heap-cap` gains an e-paper run: 960x540, `Gray2`, page margins, with strip bytes tagged as now.
  - It is informational, like the S3 tier, until real PSRAM use is measured.
  - The budget line is engine plus strips at most 8 MB less `buffer_bytes`, the IDF estimate and a margin. Backend buffers are framebuffer-class memory outside the gate, like an LCD framebuffer.
- **Measured in E1** (`heap-cap`'s e-paper table, wasm32 like the device, MiB): on the corpus and the generated pages, each followed by a navigation to the heaviest page, the engine heap peaks at 2.77 and the strip cache holds 1.44 (1 505 280 B, the table's 1.51 MB); engine plus strips peak at 4.20, against a budget of 6.83 (8 less FastEPD's 0.37 and the IDF estimate of 0.8, no margin). With the keyboard shown it adds 390 KiB (its gray cache and one RGBA row) and the peak stays at 4.19. `Gray4` holds the same one byte per pixel.

### 7. Power

Deep sleep cannot wake on touch on these boards, so there are two modes:
- **Dashboard (deep sleep):** each cycle wakes on the RTC alarm or the button, then runs Wi-Fi, `load`, tick until idle, `present` with one flashing refresh, and power-off.
  - Every wake is a cold start. The `BlobStore` in flash keeps cookies and the HTTP cache.
  - New in the core: `Browser::refresh_hint()` from `<meta http-equiv="refresh">`, to set the alarm.
  - The driver's previous frame is lost, so the first update after a wake flashes. Saving the last packed frame to flash is optional and later (flash wear).
- **Interactive (light sleep):** PSRAM is retained (ESP-IDF default, to verify on the board). The chip wakes on the touch INT GPIO or on `next_wake()`, and engine state survives. The panel is powered off between updates.

No fast-resume mechanism is needed.

### 8. Testing without hardware

- **Host goldens:** `testpages/golden/epaper/` holds 8-bit grayscale PNGs of `Gray4` and `Gray2` renders at 960x540, levels scaled to 0-255. They come from the golden test parameterised over `P`.
  - The LCD goldens stay byte-identical.
  - A test checks that damage plus blit equals a full render under gray.
- **Simulator panel (the second backend, built in E4):** `SimPanel<P>` in `crates/embedded-browser-sim/src/panel.rs`. `--panel lcd|fastepd|epdiy|spectra` chooses the caps profile, `--format rgb565|gray4|gray2|bw` overrides its format. It models:
  - latency, and the black-then-white flash of a flashing refresh: the panel is busy for `refresh_ms` (flash, full or partial), and a flash shows its area black, then white, then the new image, a third of its time each;
  - ghosting: a non-flashing refresh leaves `GHOST` (0.2, a visible placeholder, not calibrated) of each changed pixel's previous shade on the glass; unchanged pixels keep theirs, so ghosts add up until a flashing refresh clears them;
  - an update log: one line per refresh (`refresh 02: flip, screen, partial, 450 ms`).

  It runs `present` and `RefreshPolicy` unchanged and enforces the contracts (no write or refresh while busy, areas that fit the caps). It models what the policy does, not the panel. Time comes from the caller: the window feeds the wall clock; headless skips to the end of each refresh and writes `<out>-NN.png` per refresh, so a 20 s Spectra refresh costs nothing in tests.

  | Profile | Formats (default first) | Partial | Flash area | ms (flash, full, partial) | Ghost budget | `buffer_bytes` |
  |---|---|---|---|---|---|---|
  | `lcd` | any (`Rgb565`) | (LCD) | | 0 | none | 0 |
  | `fastepd` | `Gray2`, `BinaryColor`; `Gray4` | Rows; none at `Gray4` | Rects | 1000, 450, 260 | 20 partials or 5 screens; none at `Gray4` | w·h·3/4 |
  | `epdiy` | `Gray4`, `BinaryColor` | Rects | Rects | 1000, 450, 260 | 20 partials or 5 screens | 2·w·h |
  | `spectra` | any (`Rgb565`: no 6-colour format yet) | none | Screen | 20 000 each | none | 0 (controller RAM) |

  The ED047TC1 times are the old M5Paper's DU and GC16 figures plus a guessed flash; the ghost budget is a placeholder until H-E. The e-paper profiles default to their board's screen (960x540; Spectra 800x480), `ScrollMode::page` and `PaintQuality::Simplified`. New headless steps: `--swipe dy`, `--page-down`, `--page-up`; in the window, Page Up and Page Down are the buttons and the wheel flips in page mode. The press highlight (`pressed_rect`) is not drawn by the simulator; it belongs to the device backend (E6).
- **QEMU:** the S3 e-paper firmware at 960x540 `Gray2` runs with a backend that draws the gray frame onto QEMU's virtual RGB panel, for screendump goldens. FastEPD's virtual panel exercises packing only.
  - It measures instruction counts for a full frame, a press and a flip, and PSRAM peaks, like docs/m1/p4-speed-estimate.md. No S3 raster speed exists yet.
  - Espressif's QEMU emulates only that virtual RGB panel among displays (ESP-IDF guide [20]; not confirmed in the QEMU source), so neither C driver's panel I/O runs there.

## Recommended first board: M5Stack PaperS3

- It has the most memory available on e-paper (8 MB octal PSRAM) and a touch screen, so it can browse as well as show dashboards.
- Its 960x540 16-gray ED047TC1 panel is the same as the LilyGo T5 S3 Pro's, so a second board needs no new core or backend work.
- FastEPD supports it by name (`BB_PANEL_M5PAPERS3`). epdiy runs it through the board setup M5GFX supplies.
- It needs less bring-up than the T5 Pro: no TPS65185 PMIC, no PCA9535 expander, no LoRa or GPS.
- It has a battery, an RTC alarm wake and a 9.28 µA off state, so the dashboard mode can be measured as built.
- **Limit:** touch cannot wake it from deep sleep, so interactive use runs on light sleep.

Not bought for now (owner, 2026-12-01).

## Owner answers (2026-12-01)

1. **Driver:** a backend abstraction, not one C driver. FastEPD is the default e-paper backend. epdiy is an optional feature, off by default, with its LGPL-3.0 exception ADR written only when someone enables it; until then it stays out of tree. The trait is checked against epdiy on paper, and an SPI backend comes later. ADR 0013.
2. **Interactive browsing first:** confirmed, so page flip (E3) comes before power (E7).
3. **No PaperS3 now:** the hardware gate H-E is parked. E6 and E7 are planned but blocked on hardware, apart from compile-only and QEMU checks.

No owner questions are open. One is deferred to H-E: whether `Gray2`'s 4 levels look good enough, or a flashing-only `Gray4` or the epdiy backend is worth it. The gray goldens from E1 give a first look.

## Chunks

**Sequencing:**
- E1 starts after the engine split and the effects PR (#52) land.
- E1, E2 and E3 touch the same core files, so they run in sequence.
- E4 and E5 can run in parallel after E2.
- E6 and E7 are blocked on hardware beyond compile and QEMU checks.

| Chunk | Content | Depends on | Done when |
|---|---|---|---|
| **E1 Pixel format** | `PanelPixel` for `Rgb565` (today's code behind the trait), `Gray4`, `Gray2` and `BinaryColor`; `Browser<.., P = Rgb565>`; generic `Strips`, `gather` and keyboard buffer; generic `render` and `render_raw`; gray goldens; an informational `heap-cap` e-paper run | engine split, #52 | LCD goldens byte-identical; P4 speed gate passes; S3 size gate (`budget.toml`) passes; gray goldens and the gray damage-equals-full test pass; clippy and the S3 and P4 builds pass |
| **E2 Panel trait and refresh** | `Panel`, `PanelCaps`, `Area`; `RefreshPolicy` from caps; `FrameKind`; `present` with render at rest; `pressed_rect`; snap motion; `EspLcdPanel` implements `Panel`, and its `busy()` closes `plat-defect-esp-spi-bounce` | E1 | Policy tests per caps profile (none, rows, rects; ghost budget); `present` tests with a mock panel (deferred while busy, nothing written while busy, every write covered); the QEMU S3 golden is unchanged through `present`; a transition fixture draws its end state once under snap |
| **E3 Page flip** | `ScrollMode::Page`, swipe on release, `page_up` and `page_down`, whole-page prefetch, no fling | E2 | Scroll tests: flip distance and clamp; taps still tap; a flip after idle is a blit; LCD drag tests unchanged |
| **E4 Simulator panel** | `Panel` in embedded-browser-sim with the four profiles; latency, flash and ghosting model; update log | E2 (E3 for flips) | The owner can browse the corpus under each profile and see flips, partials and ghosting cleared by full refreshes |
| **E5 S3 e-paper in QEMU** | S3 firmware at 960x540 `Gray2` through a gray-on-RGB-panel backend; instruction counts for full frame, press and flip; PSRAM peaks; numbers in this doc | E2 (E3 for flips) | Estimates committed; screendump matches the gray golden |
| **E6 FastEPD backend** (blocked beyond compile) | FastEPD as an ESP-IDF component with a C shim and bindgen; `FastEpdPanel` (packing into `pCurrent`, panel task, `busy`, caps, press highlight); `boards/m5-papers3` skeleton | E2 | Docker build passes; `deny` passes; a QEMU run through `BB_PANEL_VIRTUAL` checks packing against the gray golden. Refresh is unverified until H-E |
| **E7 Power** (blocked beyond host and compile) | `refresh_hint` (core, host-tested, can come early); deep-sleep dashboard loop; light-sleep loop with touch-INT wake | E6 | `refresh_hint` test; firmware builds. Currents measured at H-E |
| **H-E Hardware gate** (parked) | Flash a PaperS3: refresh times per mode, ghost budget, level map, keyboard usability, cold-start time, sleep currents | E6 (E7 for power) | Measured numbers replace the placeholders in caps and here |
| Later | `EpdiyPanel` behind feature `epdiy` with its licence ADR; SPI backend (epd-waveshare or epdsi); `Palette6`; packed strips; saved last frame across sleep | E2 | |

## Sources

Read directly: 1, 3, 4, 6, 7, 8, 10, 15-19 and 22 (pages, GitHub source or crates.io API). Seen only in search-result summaries, not opened: 2, 5, 9, 11-14, 20, 21 and 23.

1. M5Stack PaperS3 docs: https://docs.m5stack.com/en/core/papers3 and https://docs.m5stack.com/en/core/PaperS3
2. M5Paper (IT8951) EPD canvas modes: https://docs.m5stack.com/en/arduino/m5paper/epd_canvas
3. LilyGo T5 E-Paper S3 Pro: https://github.com/Xinyuan-LilyGO/T5S3-4.7-e-paper-PRO
4. LilyGo-EPD47 (GPL-3.0, T5 4.7 S3, touch wake note): https://github.com/Xinyuan-LilyGO/LilyGo-EPD47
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
15. FastEPD (Apache-2.0; `src/FastEPD.h`, `src/FastEPD.inl`: `bbepSetPanelSize` allocations, `bbepPartialUpdate`, the C-mode include; `src/arduino_io.inl`; `CMakeLists.txt`): https://github.com/bitbank2/FastEPD and its wiki
16. epdiy (LGPL-3.0; `src/board`): https://github.com/vroland/epdiy
17. epdiy API (draw modes, high-level API, buffers): https://epdiy.readthedocs.io/en/latest/api.html
18. M5GFX (MIT; `src/lgfx/v1/panel/Panel_EPDiy.hpp`): https://github.com/m5stack/M5GFX
19. epd-waveshare (ISC) and its `WaveshareDisplay` trait: https://github.com/caemor/epd-waveshare, https://docs.rs/epd-waveshare/latest/epd_waveshare/prelude/trait.WaveshareDisplay.html
20. ESP-IDF QEMU guide (virtual RGB panel): https://docs.espressif.com/projects/esp-idf/en/latest/esp32s3/api-guides/tools/qemu.html
21. PaperS3 with ESPHome on ESP-IDF 5.5.1 (epdiy fork): https://community.home-assistant.io/t/m5stack-papers3-esphome-working-with-esp-idf-5-5-1-epdiy-fork/956107
22. crates.io API (licence, repository, dependencies): https://crates.io/crates/lilygo-epd47, https://crates.io/crates/lilygo-t5s3paperpro, https://crates.io/crates/epdpi, https://crates.io/crates/epdsi, https://crates.io/crates/it8951
23. esp_epaper (esp_lcd e-paper component): https://components.espressif.com/components/dzarda7/esp_epaper
