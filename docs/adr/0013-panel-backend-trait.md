# 0013. Panel backend trait in the core

Status: Accepted (owner-reviewed design, built in E2, 2026-12-02)
Date: 2026-12-01

## Context
The owner wants e-paper drivers as interchangeable backends, not one C driver chosen for good (2026-12-01).
- **Parallel panels (ED047TC1):** FastEPD (Apache-2.0) and epdiy (LGPL-3.0) are C drivers. The Rust drivers that exist (`lilygo-epd47`, `lilygo-t5s3paperpro`, `epdpi`) are all GPL-3.0, so none passes ADR 0005.
- **SPI panels:** epd-waveshare (ISC) and epdsi (MIT OR Apache-2.0).
- **The drivers differ in what they can do:**
  - FastEPD's non-flashing partial update works at 1-2 bpp over a row range;
  - epdiy's works at 16 gray over a rect;
  - Spectra 6 panels have none.
- **Blocking:** both C drivers block the calling task for an update (up to seconds), and SPI and I80 LCD transfers are queued (defect `plat-defect-esp-spi-bounce`). ADR 0003's DOM thread must never block.

Design: docs/plat/epaper.md.

## Decision
- **The trait lives in the core**, ESP-free (ADR 0001), beside `Net`, `BlobStore` and `ScriptHost`:
  - `trait Panel { type Format: PanelPixel; type Error; caps, write, start_refresh, busy }`;
  - `write(rect, &[Px])` writes rows into the backend's frame buffer;
  - `start_refresh(area, flash)`, where `area` is the whole screen or rects, returns at once;
  - `busy()` is a non-blocking poll. There is no blocking wait.
- **Contracts:** nothing is written while `busy()`, and every written rect is covered by a later refresh.
- **`PanelCaps`** describes the backend for its format:
  - kind: LCD or e-paper;
  - partial shape (none, rows or rects), and the area a flashing refresh accepts;
  - refresh times;
  - ghost budget;
  - buffer bytes.

  The core's `RefreshPolicy` reads only the caps, the frame's kind (navigation, flip, damage) and its damage; `Browser::present` renders through `write` and refreshes per the policy.
- **Backends and where they live:**
  - `EspLcdPanel` (LCD) and the FastEPD backend (default for e-paper) in `embedded-browser-esp`; a C driver runs on a panel task, so `busy()` reads a flag;
  - a simulator panel in `embedded-browser-sim`, with caps profiles;
  - an epdiy backend later, behind an off-by-default feature, together with its LGPL-3.0 exception ADR. It is not committed before then, because a committed binding is already the licence decision;
  - SPI backends later.

## Consequences
- Adding a panel means a backend and its caps, with no core change, as long as the format exists.
- **Testability:** until a board exists, only the LCD (QEMU golden) and the simulator backends run. FastEPD is compile-only, plus a packing check in QEMU through its virtual panel.
- **LCDs gain `busy()`:** it is the fix the SPI/I80 bounce-buffer defect needs. `render(DrawTarget)` stays for LCD code that does not use `present`.
  - `EspLcdPanel` has one bounce buffer, so a `write` of several chunks waits (yielding, at most a second) for each queued chunk before refilling it. That is the one bounded wait; `busy()` covers the transfer left at the end of a frame.
- **Two backend obligations:**
  - Packing to the driver's layout is per backend and is copied straight into the driver's buffer, so no backend keeps a second frame.
  - A backend whose driver blocks must run it off the DOM thread.
