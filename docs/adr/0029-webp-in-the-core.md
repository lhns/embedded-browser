# 0029. WebP decoded in the core with image-webp, at full size only

Status: Proposed
Date: 2026-12-08

## Context
WebP images were not shown: `image` is built without its `webp` feature and the core had no decoder. On a BBC News front page that is 22 of 23 missing images, on react.dev 9. ADR 0014 moved JPEG decoding into the core (jpeg-decoder) so it can be scaled and charged from its header. Measurements and the full design: docs/m1/streaming-and-images.md ("WebP").

## Decision
- **Decoder:** `image-webp` 0.2.5 (MIT OR Apache-2.0, pure Rust, `forbid(unsafe_code)`), called by the core like jpeg-decoder; RGBA goes to Blitz through `NetHandler::pixels`. Lossy, lossless, alpha, and the first frame of an animation (as for GIF). On every target, no feature gate.
- **Full size only:** image-webp has no reduced-size decode, and VP8's intra prediction needs every reconstructed pixel, so there is no DCT-style shortcut. A WebP over `image_pixels` or the ledger's room is a placeholder.
- **Header from our own walk of the RIFF chunks**, not from the decoder, which allocates from what a file declares before it checks it. No header (a placeholder): a bitstream whose size differs from its canvas or animation frame; VP8 partitions (the first, and each DCT partition from the frame header's count) past the chunk; a lossless stream the decoder would reject or that would trip its `assert!` on a secondary table over 4 096 entries. The walk's offsets are u64, so a chunk size near 4 GB cannot wrap a 32-bit `usize` and stall it.
- **Lossless streams are pre-parsed** (`src/webp_lossless.rs`): transforms and the entropy image are decoded as image-webp decodes them, up to the main image's pixels, so the Huffman groups the decoder will build (up to 65 536 of five tables) and their table sizes are known and charged. Pre-parse instead of a fork with a byte budget: no new fork to rebase, at the cost of following image-webp's decoder (pinned at 0.2.5; a version bump must recheck it, and the fuzz test does).
- **Charge:** the larger of the raster (8 B per pixel) and the encoded bytes plus the decode peak from the header, per kind, plus the lossless streams' tables and sub-images; a lossy still with the VP8X alpha flag is charged the compressed alpha path whichever ALPH chunk the decoder reads. Checked against a counting allocator in the tests and by a mutation fuzz (no input over its charge, no panic; also on wasm32). Measured peaks: lossy 5.9 B per pixel, lossy with alpha 10.5, lossless 8.1 (4.2 with alpha), animated 11-12; the charge is at or above each.

## Consequences
- WebP pictures show on all boards and the desktop at their full size. Over 1 MP on the P4 (800 x 480 on the S3) they stay grey; a resampled decode needs a row-wise VP8 decoder (a fork of image-webp) and is not planned.
- One new dependency whose bugs become ours. On the boards `image`'s `webp` feature stays off, so Blitz never decodes WebP itself. With feature `svg` (the desktop build), Blitz's `anyrender_svg` keeps its default features, which turn on `image`'s JPEG, GIF and WebP codecs for rasters inside SVG; an `<img>` WebP is still decoded and charged by the core first.
- A crafted lossless file can still ask for tens of MB of tables for a few pixels; it is charged that, so the ledger shows it as a placeholder instead of the board running out of memory.
- The pre-parse reads a lossless image's sub-images once more before the decode (a sixteenth of its pixels or less each).

## Amendment, 2026-12-26: WebPs scale (ADR 0031)
"Full size only" no longer holds. A still lossy WebP decodes row by row through an image-webp fork, and its colour shrinks to 1/2, 1/4 or 1/8 as the rows come. The scale is picked and charged like JPEG's. Its alpha plane, if it has one, is decoded first at full size: the full size must be within `image_pixels`, and the plane is charged at full size. Lossless and animated WebPs decode at full size, with the full size within `image_pixels`. They shrink after the decode and are charged the full-size peak. Any WebP or JPEG over 16 Mi source pixels is a placeholder, which bounds the CPU time. The header walk, the pre-parse and the "whichever ALPH" charge stand. The decoder is the fork, still 0.2.5, with `src/lossless` unchanged.
