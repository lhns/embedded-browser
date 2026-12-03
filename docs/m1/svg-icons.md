# Inline SVG icons (feature `svg`)

Date: 2026-12-03. Question: do inline `<svg viewBox="0 0 24 24"><path d="..."/></svg>` icons (Material Design Icons, Home Assistant) render with Blitz's own SVG support, and what does it cost?

`embedded-browser` feature `svg` turns on `blitz-dom/svg` and `blitz-paint/svg` (usvg, svgtypes, fontdb, anyrender_svg). Blitz serializes the `<svg>` element, resolves `currentColor` in attributes to the element's computed `color`, and hands it to usvg; the result is a replaced element sized like an image. On: `boards/p4-function-ev-real`, `boards/p4-qemu-browser`. Off: everything else, in particular the S3 boards (flash).

## Result (host, x86_64, release)

- **Draws:** yes. `testpages/icons.html` (50 icons: lines, curves, arcs, 24, 32 and 48 px by CSS) renders as expected; golden `testpages/golden/icons.png` (test `icons`, runs with `--features svg` only).
- **Colour:** `fill="currentColor"` (attribute) and `style="fill:currentColor"` work. A stylesheet rule such as `svg { fill: currentColor }` does **not**: stylo's servo build has no `fill` property and Blitz passes only the element's attributes to usvg. Icons without a `fill` attribute draw black. Home Assistant's `ha-svg-icon` sets fill by stylesheet, so this needs a fork change (serialize `color` as the root's default `fill` when none is set) before HA icons take the text colour.
- **Heap** (`measure heap`, peak of dom+style+layout, bytes): 50 icons 976,925 with SVG vs 675,376 without; 1 icon 575,736 vs 410,391. Per icon about 2.8 KB over the no-SVG DOM cost (5.4 KB), plus a one-off of about 165 KB that is mostly the host's system-font database (`FONT_DB` loads system fonts; the ESP has none, so expect far less there).
- **Host time** (`measure raster`, warm full frame, vello_cpu): 6.2-6.3 ms without, 7.7-9.7 ms with (+1.5-3 ms for 50 icons, noisy). At the 30-120x host-to-P4 ratio of docs/m1/p4-speed-estimate.md that is roughly 50-350 ms on the P4 for this page. The speed suite and its gate build `boards/p4-function-ev` without `svg`, so the committed baseline is unchanged.
- **Flash:** see the PR (CI's `p4-function-ev-real` size against 8,610,016 bytes on main). usvg also pulls `image-webp` and `zune-jpeg` (embedded raster images inside SVG), unused here.

The MDI-style paths in `testpages/icons.html` are from the Material Icons set (Apache-2.0, Google) or written for the test.
