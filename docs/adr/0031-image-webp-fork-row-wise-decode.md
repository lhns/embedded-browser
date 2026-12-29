# 0031. An image-webp fork for a row-wise lossy decode

Status: Proposed (owner approved the fork, 2026-12-26)
Date: 2026-12-26

## Context
ADR 0029 decodes WebP at full size only, so a WebP over `image_pixels` or the ledger's room is a placeholder (roadmap `eng-webp-shrink-decode`). A lossy WebP cannot be decoded at a reduced scale the way JPEG can: VP8 predicts every block from full-size reconstructed neighbours. It can be decoded one macroblock row at a time and shrunk as the rows arrive, which is what libwebp's scaled output does. image-webp 0.2.5 cannot do this: it reconstructs the whole frame, then loop-filters it, then converts it.

## Decision
- **Fork:** `lhns/image-webp`, branch `embedded-browser-patches`, based on the 0.2.5 release (`a822378`). It is pinned by rev in the root `[patch.crates-io]`, in every board's patch block and in every lockfile, as the other forks are (ADR 0009). The version stays 0.2.5, so the `=0.2.5` requirement and `image`'s own dependency resolve to the fork, and only one copy is built. The licence stays upstream's (MIT OR Apache-2.0).
- **Patch scope:** one new public method, `WebPDecoder::read_image_rows(f)`. It covers still lossy images only and returns `UnsupportedFeature` for anything else. It hands each run of finished rows (16 at most) to `f`, in `read_image`'s layout and with exactly `read_image`'s bytes (fork test `tests/rows.rs`: the gallery images and 96 libwebp encodings covering filter types, sharpness, partition counts, segments, odd sizes and alpha kinds). The VP8 decoder keeps two macroblock rows of the planes, not the frame. Each row is loop-filtered as soon as it is predicted, since prediction reads only the saved borders. A row is released once the next row's filter and the fancy upsampling can no longer change it. The alpha plane is decoded first, at full size, and unfiltered in place. Before that the VP8 frame header's size is checked against the canvas, and the plane's size is computed with checked arithmetic. `src/lossless` is untouched, so ADR 0029's pre-parse still mirrors it. The full-frame path is unchanged apart from a row offset that is 0 there.
- **Core:** `webp::decode_scaled` streams a still lossy image through a box filter to 1/2, 1/4 or 1/8, the JPEG divisors, picked by the same rule (`plan`/`choices` in `engine/load.rs`). It holds the output, one row of sums, a 16-row strip and the decoder's two macroblock rows. Lossless and animated images decode whole, then shrink, and the full-size image is freed at once. They are charged that full-size peak, and their full size must be within `image_pixels`. So is a lossy image with alpha: its alpha plane is full size (a compressed ALPH needs the lossless decoder, which cannot stream).
- **CPU bound:** a scaled decode still decodes every source pixel. So a WebP, JPEG, PNG or GIF over 16 Mi source pixels (`SCALED_SOURCE_PIXELS`, so a 4000 x 4000 photo passes) is a placeholder at any scale.
- **Cache:** unchanged. Only encoded responses are cached (`cache.rs`), so a reduced image is never stored, and a changed reduction rule leaves no stale entry.
- **Upstreaming:** offer `read_image_rows` to image-rs/image-webp as a PR. Once a release carries it (or an equivalent), drop the fork and pin that release. Until then, a bump of image-webp means rebasing this branch and rechecking ADR 0029's pre-parse.

## Consequences
- Large lossy WebPs show, scaled, on every board. A 4000 x 3000 photo decodes at 1/8 with a peak of about the output plus 0.5 MB (test `a_large_lossy_webp_decodes_within_its_output_and_a_strip`), where the whole decode needed over 60 MB. Below the pixel cap a lossy WebP also peaks lower than before, though the ledger still charges at least the raster's 8 B per pixel.
- It saves memory, not CPU: every pixel is still decoded, and the box filter adds a pass over the rows.
- Over the pixel cap, lossless, animated and alpha WebPs stay placeholders, as before.
- One more fork to rebase. The patch is small (about 250 lines of source, plus its test) and self-contained.
