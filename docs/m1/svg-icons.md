# Inline SVG icons (feature `svg`)

Date: 2026-12-03. Question: do inline `<svg viewBox="0 0 24 24"><path d="..."/></svg>` icons (Material Design Icons, Home Assistant) render with Blitz's own SVG support, and what does it cost?

`embedded-browser` feature `svg` turns on `blitz-dom/svg` and `blitz-paint/svg` (usvg, svgtypes, fontdb, anyrender_svg). Blitz serializes the `<svg>` element, resolves `currentColor` in attributes to the element's computed `color`, and hands it to usvg; the result is a replaced element sized like an image. Verdict: **not enabled on any board**, because it costs about 870 KB of flash on the P4 (below). The feature stays for host measurement and the icons golden. The boards draw icons with the fork's path-only painter instead (`svg-path`, last section).

## Result (host, x86_64, release)

- **Draws:** yes. `testpages/icons.html` (50 icons: lines, curves, arcs, 24, 32 and 48 px by CSS) renders as expected; golden `testpages/golden/icons.png` (test `icons`, runs with `--features svg` only).
- **Colour:** `fill="currentColor"` (attribute) and `style="fill:currentColor"` work. A stylesheet rule such as `svg { fill: currentColor }` does **not**: stylo's servo build has no `fill` property and Blitz passes only the element's attributes to usvg. Icons without a `fill` attribute draw black. Home Assistant's `ha-svg-icon` sets fill by stylesheet, so this needs a fork change (serialize `color` as the root's default `fill` when none is set) before HA icons take the text colour.
- **Heap** (`measure heap`, peak of dom+style+layout, bytes): 50 icons 976,925 with SVG vs 675,376 without; 1 icon 575,736 vs 410,391. Per icon about 2.8 KB over the no-SVG DOM cost (5.4 KB), plus a one-off of about 165 KB that is mostly the host's system-font database (`FONT_DB` loads system fonts; the ESP has none, so expect far less there).
- **Host time** (`measure raster`, warm full frame, vello_cpu): 6.2-6.3 ms without, 7.7-9.7 ms with (+1.5-3 ms for 50 icons, noisy). At the 30-120x host-to-P4 ratio of docs/m1/p4-speed-estimate.md that is roughly 50-350 ms on the P4 for this page. The speed suite and its gate build `boards/p4-function-ev` without `svg`, so the committed baseline is unchanged.
- **Flash (P4 real image, CI):** 9,500,288 bytes with `svg` on `p4-function-ev-real` and `p4-qemu-browser` against 8,611,776 on main: **+888,512 bytes (about 868 KB)**, over the 400 KB bar. usvg pulls `fontdb`, `svgtypes`, `roxmltree`, `simplecss`, `image-webp`, `zune-jpeg` (raster images inside SVG, unused here) and anyrender_svg. fontdb also needed `memmap2::MmapOptions` in the ESP stand-in (`boards/patches/memmap2`); that patch is not kept.

The MDI-style paths in `testpages/icons.html` are from the Material Icons set (Apache-2.0, Google) or written for the test.

## Path-only painter (feature `svg-path`, built)

`embedded-browser` feature `svg-path` turns on the Blitz fork's `svg-path` (`blitz-dom/src/node/svg_path.rs`, ADR 0009 amendment of 2026-12-03). It is on for every firmware board that runs the engine: `p4-function-ev-real`, `p4-qemu-browser`, `s3-real` and `s3-qemu-browser`. `boards/p4-function-ev` (the speed gate build) leaves it off, as for `svg`.

- **Scope:** an inline `<svg>` whose content is only `<path>`, `<g>`, `<title>` and `<desc>` is a replaced element. `d` is parsed with `kurbo::BezPath::from_svg` at box construction. The intrinsic size comes from `width`/`height` (px) and the `viewBox` ratio, and paint does one fill per path in the viewBox-to-content-box transform (`preserveAspectRatio` alignments with `meet`, or `none`), with `fill-rule`.
- **Fill:** the `style` attribute's `fill`, then the `fill` attribute, inherited through `<g>` and `<svg>`. `currentColor` resolves to the path's CSS `color` at paint time, and `none` skips the path. `fill-opacity` and `opacity` multiply into the alpha.
- **Deviations (owner decision):**
  - A path with no `fill` anywhere takes the CSS `color` (currentColor), not black, so a stylesheet `svg { color: red }` gives red icons and Home Assistant's stylesheet-coloured icons take the text colour.
  - `opacity` on a `<g>` or the `<svg>` multiplies into each path instead of compositing the group, which differs only where its paths overlap.
- **Fallback:** anything else that changes the rendering leaves the box blank but sized: other elements, `transform` (on the paths, groups or the `<svg>` attribute), a stroke other than `none`, `url()` or other non-colour fills, `clip-path`, `mask`, `filter`, markers, `slice`. The first such SVG logs once at debug level through `tracing`. No board turns on `blitz-dom/tracing`, so on the boards the log is compiled out.
- **Not detected (drawn as if unset):** `display` and `visibility` as presentation attributes on a `<path>` or `<g>`, `visibility` from CSS, and `opacity` set on a path by a stylesheet. CSS `display: none` on a path or group is honoured.
- **Golden:** `testpages/golden/icons-path.png` (test `icons_path`, runs with `--features svg-path`) renders `icons.html`. The `fill="currentColor"` icons match the usvg golden `icons.png` within the golden tolerance. Every other icon differs only by colour: black there, the CSS colour here. Unit tests are in `crates/embedded-browser/src/svg_path_tests.rs` (fill resolution, fill-rule, opacity, fallback, size, redraw after changing `d`, `fill`, a class or adding a path) and the fork's `svg_path` module.
- **Flash (CI, app images against main `407d13e`):**

  | image | main | `svg-path` | delta |
  |---|---|---|---|
  | `p4-function-ev-real` | 8,633,376 | 8,647,952 | +14,576 (14.2 KB) |
  | `s3-real` | 8,667,344 | 8,683,152 | +15,808 (15.4 KB) |
  | `s3-qemu-browser` | 7,462,848 | 7,477,168 | +14,320 (14.0 KB) |

  The S3 deltas are under the 30 KB bar, so the S3 boards keep it on. Colours are parsed by Stylo, which is already linked.
- **Heap** (`measure heap`, engine peak, bytes, as above): 50 icons 728,463 against 675,323 without the feature, so about 1.06 KB per icon. 1 icon 411,983 against 410,391 (+1.6 KB). It is the parsed path, at 56 B per segment and trimmed to its length. There is no one-off cost: usvg's font database is not linked.
- **Host time** (`measure raster --iters 15`, warm full frame, vello_cpu, two runs each): 5.4 and 6.7 ms without the feature, 6.7 and 7.6 ms with it, so about +1 ms for 50 icons, almost all in paint (scene building). usvg added 1.5-3 ms. At the 30-120x host-to-P4 ratio, that is roughly 30-120 ms on the P4 for this page of 50 icons. The P4 speed gate builds `boards/p4-function-ev` without the feature, and the corpus has no inline SVG, so its counts are unchanged.

## SVG files (2026-12-08)

`<img src=x.svg>` and SVG backgrounds (12-13 per Wikipedia page: UI icons, logos) go through the same usvg path as inline SVG with feature `svg`. `svg-path` does not draw them. PR #162.

- **Core:** with `svg`, every subresource that is not a raster (by its magic, whatever its type says) and that usvg would take is an SVG: it is read as Blitz reads it (SVGZ decompressed, but only up to `image_bytes`; UTF-8; XML with a DTD, within 200 000 nodes) and its root is `<svg>`. Without the feature nothing changes: Blitz cannot parse it and the image is not shown.
- **Charge** (`src/svg_check.rs`, review of PR 162): what usvg builds, counted before it builds it. Every `<use>` is followed to its target, as usvg copies it in: 800 B per element after expansion (measured 370-610 at usvg's parse peak), 700 B per character of `<text>` (glyph paths with the desktop's system fonts, 510-570 measured), 3 B per source byte, and 8 B per pixel of a `data:` raster in `<image>` (decoded at every paint). Refused (a placeholder): a `<use>` cycle, more than 50 000 elements after expansion, SVG data in `<image>` (a nested document), `<pattern>` (anyrender_svg renders each tile at its size in user units: 64 MB for a large one), a `data:` raster of no known format or over `image_pixels`. 1.4 KB of nested `<use>` that held 54 MB, and an `<image>` of SVG data that held 436 MB, are placeholders now.
- **Inline `<svg>`** goes to usvg too: the cut's walk (`cost.rs`) charges each shown outermost `<svg>` the same count from the DOM, and one that would be refused costs 256 MB, so the page is cut before it.
- **RAM** (wasm32, `heap-cap-page`, P4 config, bytes; with against without `svg`; `testpages/svg/`):

  | page | file bytes | engine peak delta | settled (held) delta |
  |---|---|---|---|
  | 12 icons | 3,534 | +42,144 | +14,488 (1.2 KB each) |
  | logo with gradients | 1,675 | +86,227 | +7,703 |
  | map, 300 paths | 151,279 | +348,876 | +170,353 |
  | `svg-files.html` (all of them, 16 images) | 179 KB | +450,668 | +190,524 |

  The tree holds 1.1 times a large file and up to 5 times a small one; the parse peaks near 2.3 times. The logo's peak is at paint (gradients), not held. There are no system fonts on wasm32 or the ESP, so `FONT_DB` costs nothing there (165 KB on the host); text inside an SVG file draws nothing without fonts in that database.
- **Flash** (CI, `svg` on the four engine boards in a measurement commit, reverted in the next; against main `a6436bf`):

  | image | main | with `svg` | delta |
  |---|---|---|---|
  | `p4-function-ev-real` | 9,522,624 | 10,392,352 | +869,728 (849 KiB) |
  | `s3-real` | 8,927,072 | 9,857,120 | +930,048 (908 KiB) |
  | `s3-qemu-browser` | 7,504,720 | 8,445,472 | +940,752 |
  | `s3-qemu-browser-js` | 8,338,048 | 9,274,368 | +936,320 |

  All under 12 MiB. usvg links `image-webp`, which the core has anyway with PR #159, so with both the sum is a little less. fontdb needs `memmap2::MmapOptions` in the board stand-in (in the measurement commit only). The boards keep `svg` off: the owner's call.
- **Host:** measured on the sim's Windows release binary: +2,414,592 bytes (21.3 to 23.8 MB, system font loading included); the desktop binary grows by about as much.
- **On:** the desktop build (`embedded-browser-desktop`'s `js` feature, which its packages and CI build with; `svg` takes over from `svg-path` there). The sim stays as it was. Golden `svg-files` (feature `svg`) and `image_tests::svg_files_are_shown_and_charged`.

