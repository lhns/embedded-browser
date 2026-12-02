# 0014. Cut documents at the download limit, and decode images scaled in the core

Status: Accepted (owner, 2026-12-01)
Date: 2026-12-01

## Context
Pages over `Limits::document_bytes` (2 MB on the P4, 512 KB on the S3) get a placeholder, although the engine can cut any page short (docs/m1/truncate.md). Images over `image_pixels` (1 MP on the P4: any photo wider than about 1200 px) or the ledger get a grey placeholder, and an image costs about 8 B per pixel at its peak (decode 7, raster 8 with vello's copy), not the 4 B charged. Blitz decodes images with the `image` crate (zune-jpeg), which cannot decode at reduced size, and lays an image out at its decoded size. The S3 js image has about 89 KB of flash left. Measurements and the full design: docs/m1/streaming-and-images.md.

## Decision
- **`Net` API:** `Request::truncate` and `Response::truncated` (both additive; the structs are `non_exhaustive`). With `truncate`, an adapter stops reading at `max_bytes` and returns what it has, marked truncated, instead of `NetError::TooLarge`. The engine sets it on document requests only. A truncated body is cut short like a page over the heap budget; its note gives no total; it counts as a dropped script (scripts off); the HTTP cache does not store it.
- **Images are decoded in the core where today shows a placeholder,** at 1/2, 1/4 or 1/8 scale, charging encoded bytes, working memory from the header and output. Every image shown today is still shown at full size (PNG and GIF bit for bit; JPEG through the new decoder, see below).
- **JPEG decoder:** `jpeg-decoder` 0.3 (MIT OR Apache-2.0, `default-features = false`) replaces zune-jpeg; the `image` crate's `jpeg` feature is turned off and the core decodes every JPEG. Conditional on the S3 image not growing (a wasm proxy says about 80 KB smaller; chunk B1a measures Xtensa on the current main). Full-size JPEG pixels may differ by rounding; no golden has a JPEG.
- **Blitz fork:** `RasterImageData` carries the natural (intrinsic) size apart from its pixel size, and `NetHandler` gains a defaulted `pixels` entry for decoded images. Layout uses the natural size; paint scales.
- **Image charge:** images are charged at their measured peak (about 8 B/px, or 4 B/px plus a per-band reserve for vello's copy), fixed as a defect ahead of the scaled decode.
- **Off the DOM thread:** if decoding is slow on the P4, a board-provided executor runs it; the core stays thread-free, not resumable decoders.
- **Not decided here:** full streaming (a body stream kind on `Net`, a push parse in the fork, an appendable `BlobStore`). It waits for H1's load times.

## Consequences
- Pages over `document_bytes` show their beginning on both tiers; the S3 shows most Wikipedia articles, which it refuses today. The body is still in RAM during the parse, as today; measured, it never sets the engine peak.
- Photos over the pixel cap are shown at reduced resolution instead of a grey box. Progressive JPEG and interlaced PNG need about 3 B per source pixel whatever the scale, so large ones keep the placeholder.
- One new dependency, and a decoder the core owns: JPEG decode quality and bugs become ours. jpeg-decoder is in maintenance mode upstream; the fallback is a scaling patch in a zune-jpeg fork.
- A fork patch to rebase on each Blitz bump (ADR 0009).
- Decoding starts on the DOM thread; if a photo page in the P4 speed suite is slow, a board-provided executor runs it off the thread (the core itself stays thread-free).
- On the S3, cut documents can reach the 4 MB tier, so the S3 config is gated at 4 MB before A1 is enabled there.
