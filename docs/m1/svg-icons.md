# Inline SVG icons (feature `svg`)

Date: 2026-12-03. Question: do inline `<svg viewBox="0 0 24 24"><path d="..."/></svg>` icons (Material Design Icons, Home Assistant) render with Blitz's own SVG support, and what does it cost?

`embedded-browser` feature `svg` turns on `blitz-dom/svg` and `blitz-paint/svg` (usvg, svgtypes, fontdb, anyrender_svg). Blitz serializes the `<svg>` element, resolves `currentColor` in attributes to the element's computed `color`, and hands it to usvg; the result is a replaced element sized like an image. Verdict: **not enabled on any board**, because it costs about 870 KB of flash on the P4 (below). The feature stays for host measurement and the icons golden.

## Result (host, x86_64, release)

- **Draws:** yes. `testpages/icons.html` (50 icons: lines, curves, arcs, 24, 32 and 48 px by CSS) renders as expected; golden `testpages/golden/icons.png` (test `icons`, runs with `--features svg` only).
- **Colour:** `fill="currentColor"` (attribute) and `style="fill:currentColor"` work. A stylesheet rule such as `svg { fill: currentColor }` does **not**: stylo's servo build has no `fill` property and Blitz passes only the element's attributes to usvg. Icons without a `fill` attribute draw black. Home Assistant's `ha-svg-icon` sets fill by stylesheet, so this needs a fork change (serialize `color` as the root's default `fill` when none is set) before HA icons take the text colour.
- **Heap** (`measure heap`, peak of dom+style+layout, bytes): 50 icons 976,925 with SVG vs 675,376 without; 1 icon 575,736 vs 410,391. Per icon about 2.8 KB over the no-SVG DOM cost (5.4 KB), plus a one-off of about 165 KB that is mostly the host's system-font database (`FONT_DB` loads system fonts; the ESP has none, so expect far less there).
- **Host time** (`measure raster`, warm full frame, vello_cpu): 6.2-6.3 ms without, 7.7-9.7 ms with (+1.5-3 ms for 50 icons, noisy). At the 30-120x host-to-P4 ratio of docs/m1/p4-speed-estimate.md that is roughly 50-350 ms on the P4 for this page. The speed suite and its gate build `boards/p4-function-ev` without `svg`, so the committed baseline is unchanged.
- **Flash (P4 real image, CI):** 9,500,288 bytes with `svg` on `p4-function-ev-real` and `p4-qemu-browser` against 8,611,776 on main: **+888,512 bytes (about 868 KB)**, over the 400 KB bar. usvg pulls `fontdb`, `svgtypes`, `roxmltree`, `simplecss`, `image-webp`, `zune-jpeg` (raster images inside SVG, unused here) and anyrender_svg. fontdb also needed `memmap2::MmapOptions` in the ESP stand-in (`boards/patches/memmap2`); that patch is not kept.

The MDI-style paths in `testpages/icons.html` are from the Material Icons set (Apache-2.0, Google) or written for the test.

## Minimal path-only painter (design, not built)

For the same icons without usvg: in the Blitz fork, treat an inline `<svg>` whose children are only `<path d fill?>` (and `<g>` without transforms) as a replaced element.

- **Parse:** `kurbo::BezPath::from_svg` (kurbo is already linked, handles arcs and relative commands) for `d`; `viewBox`, `width`, `height` from attributes; fill from the `fill` attribute with `currentColor` resolved to the element's computed `color` (as the fork's serializer does today), `none` skipped, default black. Anything else (stroke, transform, gradients, `<use>`, text) makes the element fall back to blank.
- **Layout and paint:** intrinsic size and aspect from `width`/`height`/`viewBox`, sized by CSS like an image; paint one `scene.fill` per path with the viewBox-to-content-box affine (anyrender `PaintScene`, as box shadows and borders already do).
- **Estimates:** flash 10-25 KB (the path glue; no new crates), heap about 1-3 KB per MDI icon (a path of 30-60 segments at 32-56 B each) and no 165 KB database, paint cost one vello_cpu fill per icon, below the usvg figures above. About 200-300 lines in `lhns/blitz` plus a pin bump in the 7 manifests.
- **Open:** the stylesheet-`fill` case (Home Assistant). With our own painter a path without `fill` could take the text colour, which deviates from the SVG default (black) but matches how icon sets are used; the owner decides.
