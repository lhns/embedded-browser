# 0012. Panel pixel format as a type parameter

Status: Proposed
Date: 2026-12-01
Amends: the `render` and `render_raw` signatures in ADR 0003's decision (the RGB565 forms stay)

## Context
The core converts each rasterized RGBA row to dithered RGB565 once (`convert_row`). From there the strip cache, the keyboard buffer, `render` and `render_raw` all carry `u16`. E-paper panels take 2-16 gray levels or a 6-colour palette (design: docs/plat/epaper.md). On the first e-paper board, the PaperS3 (8 MB PSRAM, 960x540), the strip cache with whole-page margins costs 3.0 MB as RGB565 and 1.5 MB as one byte per pixel. Only the second fits beside the 4 MB engine heap and the driver's buffers. The LCD path must not slow down or change its goldens.

## Decision
- **One concept:** a trait `PanelPixel` with a pixel type `Px`, a `WHITE` value and `convert_row` (premultiplied RGBA to `Px`, dithered at page coordinates).
  - `Rgb565` (`Px = u16`) is today's code behind the trait.
  - `Gray<const LEVELS: u8>` (`Px = u8`) gives one level per byte, unpacked.
  - A palette format can be added the same way.
- **Type parameter:** `Browser<N, S = NoStore, H = NoScripts, P: PanelPixel = Rgb565>`, so existing code is unchanged. Strips, `gather` and the keyboard buffer hold `P::Px`.
  - `render(DrawTarget<Color = Rgb565>)` exists for `Rgb565` only.
  - `render_raw(&mut [P::Px], stride)` and a sink form, `render_px`, work for every format.
- **Every format uses the 4x4 Bayer threshold keyed on page coordinates** (screen coordinates for fixed boxes), so strips, damage rects and blits agree, and an unchanged re-render gives identical pixels. Error diffusion is not used for page content.
- **Packing and waveforms belong to the panel adapter:** packing to the driver's 1, 2 or 4 bpp, and the choice of waveform. The core stays ESP-free (ADR 0001) and gives each render a `FrameKind`, plus a pure `RefreshPolicy` that adapters and the simulator share.

## Consequences
- The LCD firmware compiles one instance, with no per-pixel branch and no change to its goldens or speed baseline.
- Gray strips take half the memory of RGB565 strips. Packed strips would take a quarter or an eighth, but are not done, because rect copies would need bit shifts.
- The format is fixed at compile time per board. A board that wants both formats needs two `Browser` types, which no board does.
- `impl` blocks in `lib.rs` gain a type parameter, a mechanical change.
- The e-paper driver (FastEPD, Apache-2.0, or epdiy, LGPL-3.0) is not decided here. epdiy would need its own licence-exception ADR (ADR 0008).
