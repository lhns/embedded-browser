# 0003. Core API on a single DOM thread

Status: Accepted
Date: 2026-11-27 (revised in M1 slices 1 to 4 and the net features)

## Context
The core must run on a device with one engine thread and no blocking I/O in the render path, and leave room for a JS engine later without an API break. M0 (docs/m0/host-results.md) found:
- Blitz exposes restyle damage (`Node::damage()`), readable only between `resolve_stylist()` and `resolve()`. Relayout side effects (an insertion that grows a grid row) carry no damage.
- `paint_scene`'s offsets only add, so a band is selected by scrolling the viewport to it. Blitz then culls to the band.
- Per-band fixed cost makes full-width band re-raster too slow for H1's ≤100 ms highlight, so damaged bands are also clipped in x.

## Decision
- `Browser<N: Net>` with `new(Config, net)`, `load`, `tick() -> bool`, `is_idle`, `invalidate`, `render(&mut impl DrawTarget<Color = Rgb565>) -> Result<DamageRects, _>` and `render_raw(&mut [u16], stride) -> DamageRects`. The public API has no Blitz, Stylo or http types.
- `Net` is non-blocking: `fetch(Request) -> ReqId`, `poll() -> Option<(ReqId, Result<Response, NetError>)>`, `cancel`. `tick()` drains completions; the main document goes through it too, `data:` URLs are handled in the core. `Request::max_bytes` lets the implementation stop reading early. The same trait will serve JS fetch; WebSocket methods come with JS.
- `Limits` caps: document bytes (a placeholder page), subresource bytes (dropped), image bytes and header-checked image pixels (a grey placeholder image), subresource count. A page too big for the heap is cut short, not rejected: the parse stops at `dom_nodes` nodes or when its estimated heap reaches `page_heap`, a note ends the shown part, and later stylesheets and images over that budget are dropped or get the placeholder (docs/m1/truncate.md).
- Damage = restyle damage of each element (mapped to its inline root when it has no box), plus a diff of every box's absolute visual rect (border box grown by outset shadows and outline) against the previous resolve. A tick that delivers a resource redraws the full screen. `render` re-rasters, per band, one rect spanning the damage in that band, clipped in x and y, and returns the rects written.
- The API grew slice by slice after this decision (input, scrolling, on-screen keyboard, storage, net features, script hook). What was built, by area, is in docs/api.md.

## Consequences
- JS (v2) plugs in through the sink, script hook and `Net` without breaking the API.
- No locking in the engine; slow rasterization is bounded per band.
- Measured on the dashboard: a class toggle re-rasters 9 % of the screen, a text edit 0.5 %, a list insertion that reflows the page 85 %. The incremental frame equals a full render in all three.
- Peak heap through this API on wasm32 (engine plus 32px bands, framebuffer excluded): dashboard 1.37 MB, article 3.90 MB, links 1.91 MB. The CI `heap-cap` job fails above 12 MB.
- Known limit (Blitz): `submit_form` does nothing for schemes other than http, https, data and mailto, so forms on `file:` pages do not submit; tests use a mock `Net` with `http:` URLs.
- `position: fixed` children of the root cancel the viewport scroll, so banding would repeat them in every band; the strip cache paints them separately (see above).
- The cache is extra heap beside the engine's: up to 3.8 MB at 1024x600 (PSRAM on the device). Revised 2026-11-29 (owner decision `eng-decide-strip-cache-in-gate`): it counts against device memory, and `heap-cap` gates two numbers per page: the engine heap without the strip cache (at most 12 MB) and engine plus cache (at most 18 MB) after a worst-case run that scrolls the cache full and then navigates to the heaviest page. Strip bytes are tagged when allocated, not subtracted. Budget and numbers: docs/m1/heap.md. `strip_margin` is set per board.
- Pixels are dithered when converted to RGB565 (2026-11-29, roadmap `eng-decide-dithering`): a 4x4 Bayer threshold keyed on page coordinates, so a strip, a damage rect and a blit of the same page point give the same pixels. Fixed boxes are keyed on screen coordinates, since they do not move with the page. White and black stay exact.
- A navigation frees the old document when it starts, before the new document's bytes arrive (the old page's heap is free for them and the parse; the panel keeps its last frame, and input does nothing until the new page is in). The strip buffers stay in the cache's pool and are reused.
