# 0012. Panel pixel format as a type parameter

Status: Accepted (owner-reviewed design, built in E1, 2026-12-02)
Date: 2026-12-01
Amends: the `render` and `render_raw` signatures in ADR 0003's decision (the RGB565 forms stay)

## Context
The core converts each rasterized RGBA row to dithered RGB565 once (`convert_row`). From there the strip cache, the keyboard buffer, `render` and `render_raw` all carry `u16`. E-paper panels take 2, 4 or 16 gray levels, or a 6-colour palette (design: docs/plat/epaper.md).

On the first e-paper board, the PaperS3 (8 MB PSRAM, 960x540), the strip cache with whole-page margins costs 3.0 MB as RGB565 and 1.5 MB at one byte per pixel. Only the second fits beside the 4 MB engine heap and the driver's buffers. The LCD path must not slow down or change its goldens.

## Decision
- **One concept:** a trait `PanelPixel`, implemented by the core for embedded-graphics colour types: `Rgb565`, `Gray4` (16 levels), `Gray2` (4 levels) and `BinaryColor` (2 levels, `Off` black). It has:
  - a stored pixel type `Px`: the colour's raw value, unpacked. `u16` for `Rgb565`; for gray a `u8` holding the gray level (the quantised luma), 0 black to 15, 3 or 1 white, which is what `Gray4::new`, `Gray2::new` and `BinaryColor` take. Goldens scale it to 0-255; a per-board level map indexes it;
  - a `WHITE` value;
  - `convert_row`, from premultiplied RGBA to `Px`, dithered at page coordinates;
  - `color(Px) -> Self`, for the `DrawTarget` convenience.

  The trait is sealed: the core implements it.

  The `Rgb565` impl is today's code. A palette format (no embedded-graphics type exists) would be the one colour type we define.
- **Type parameter:** `Browser<N, S = NoStore, H = NoScripts, P: PanelPixel = Rgb565>`, so existing code is unchanged. Strips, `gather` and the keyboard buffer hold `P::Px`, unpacked. A browser gets its format from `with_format::<P>()`, like `with_scripts`; the constructors stay RGB565 (a default type parameter does not drive inference).
  - The strip cache and conversion buffer are owned by `Browser` and passed into the engine's raster calls, so the engine itself is not generic.
- **Output:**
  - Row slices are the fast path: `render_raw(&mut [P::Px], stride)`, and `Panel::write` (ADR 0013).
  - `render(&mut impl DrawTarget<Color = P>)` is a per-pixel convenience.
- **Dither:** every format uses the 4x4 Bayer threshold keyed on page coordinates (screen coordinates for fixed boxes). Strips, damage rects and blits agree, and an unchanged re-render gives identical pixels. Error diffusion is not used for page content.
- **Packing belongs to the panel backend (ADR 0013):** packing to the driver's 1, 2 or 4 bpp happens straight into the driver's buffer. The core stays ESP-free (ADR 0001).

## Consequences
- The LCD firmware compiles one instance, with static dispatch and no per-pixel branch. Its goldens must stay byte-identical, and the P4 speed gate must pass.
- Gray strips take half the memory of RGB565 strips. Packed strips are not done, because rect copies would need bit shifts.
- The format is fixed at compile time per board. A board that wants two formats needs two `Browser` types, which none does.
- `impl` blocks in `lib.rs` gain a type parameter, a mechanical change.
