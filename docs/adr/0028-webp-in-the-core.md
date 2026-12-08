# 0028. WebP decoded in the core with image-webp, at full size only

Status: Proposed
Date: 2026-12-08

## Context
WebP images were not shown: `image` is built without its `webp` feature and the core had no decoder. On a BBC News front page that is 22 of 23 missing images, on react.dev 9. ADR 0014 moved JPEG decoding into the core (jpeg-decoder) so it can be scaled and charged from its header. Measurements and the full design: docs/m1/streaming-and-images.md ("WebP").

## Decision
- **Decoder:** `image-webp` 0.2.5 (MIT OR Apache-2.0, pure Rust, `forbid(unsafe_code)`), called by the core like jpeg-decoder; RGBA goes to Blitz through `NetHandler::pixels`. Lossy, lossless, alpha, and the first frame of an animation (as for GIF). On every target, no feature gate.
- **Full size only:** image-webp has no reduced-size decode, and VP8's intra prediction needs every reconstructed pixel, so there is no DCT-style shortcut. A WebP over `image_pixels` or the ledger's room is a placeholder.
- **Header from our own walk of the RIFF chunks**, not from the decoder: the lossy decoder sizes its planes from the VP8 frame header before it checks them against the canvas. A file whose bitstream size differs from its canvas (or its animation frame) has no header and gets a placeholder.
- **Charge:** the larger of the raster (8 B per pixel) and the encoded bytes plus the decode peak from the header, per kind; checked against a counting allocator in the tests. Measured peaks: lossy 5.9 B per pixel, lossy with alpha 10.5, lossless 8.1 (4.2 with alpha), animated 11-12; the charge is at or above each.

## Consequences
- WebP pictures show on all boards and the desktop at their full size. Over 1 MP on the P4 (800 x 480 on the S3) they stay grey; a resampled decode needs a row-wise VP8 decoder (a fork of image-webp) and is not planned.
- One new dependency whose bugs become ours; `image`'s `webp` feature stays off, so Blitz never decodes WebP itself.
- Not charged: the Huffman tables of a lossless image with many groups (a crafted file can hold far more than its pixels need). Real encoders use few groups.
