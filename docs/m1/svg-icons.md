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
- **Budget** (second review of PR 162): a count of what usvg builds, kept beside usvg, diverged from it (an id used twice: usvg takes the first; two `href`s: usvg takes the un-namespaced one; markers copied at every vertex), and 2 KB files reached 106-500 MB. So usvg itself builds within a budget: our usvg fork's `Options::budget` (ADR 0009, amendment 2026-12-09) charges every node it adds, with what it owns (path data, ids, text and its glyph paths), and its XML and parse tree while they are held (roxmltree reserves a node per `<` and an attribute per `=` before it parses, wherever they are: 72 MB for 1 MB of `=` in a comment, so the XML is charged 80 B for each plus 1 B per byte), nested SVG images included; past it, the conversion stops and fails. The Blitz fork passes one in per SVG (`util::SvgLimits`) and, with it, refuses `<pattern>` (anyrender_svg renders each tile at its size: 64 MB for a large one) and `<feImage>` (rendered into a scene of its own, outside the paint bound below; rare), leaves out a `data:` raster over `image_pixels`, and charges the pixels of the others (decoded at every paint).
- **Files** (`deliver`): before Blitz gets the SVG, the core checks only what Blitz would do first (`src/svg_check.rs`). An SVG whose XML tree does not fit in the room left is refused before anything parses it. Otherwise the budget is the room left on the page, capped at 16 MB and 50 000 nodes; Blitz charges the XML tree to it while it is held. Any other body an image handler may try as SVG (a stylesheet path, an HTML error page) is handed over within the same budget. The image is charged what usvg reports it holds after parsing. Over the budget, usvg stops and Blitz decodes the grey placeholder the limits carry instead (`SvgLimits::placeholder`), as for other refused images.
- **Inline `<svg>`**: Blitz parses each outermost `<svg>` when it builds its box, after the cut. The cut's walk (`cost/estimate.rs`) charges each shown one the budget Blitz later gives it (`BaseDocument::set_svg_limits`, the same function): 1 KB, plus 1 KB per element, 2.5 KB per character of text and 16 B per byte of source, and its XML tree (80 B per `<` and `=` of the serialized source, 1 B per byte). The page is charged the first part of each and the largest XML, since Blitz parses one at a time. Its rasters take the page's `image_pixels` (the engine's `Limits`, through the hook). A sub-document (iframe) keeps the parent's limits. So the page is never charged less than usvg may build. An `<svg>` that needs more is not drawn. That covers `<use>` of something in the same `<svg>`, but not a copy of a large image from the image cache.
- **Entities** (re-review): DTD entities expand before usvg sees anything (11 KB to 200 MB). `Budget::xml_bytes` adds their expansion where they are referenced, as roxmltree expands them (first declaration wins, parameter entities too, external ones empty, 10 deep), at twice their length plus an entry per `<` and `=`. Past 256 KB of expansion, or a DTD it cannot read, the file is refused before anything parses it. Small namespace entities (Illustrator's) pass. The DOCTYPE is read strictly (third review): the prolog is skipped as XML defines it, so a DOCTYPE inside a prolog comment or processing instruction no longer hides the real one (11 KB decoys had expanded to 200 MB, charged nothing). A parameter entity reference in the internal subset, anything the scan cannot read, or a second DOCTYPE counts as unbounded. Of two declarations of a name the larger counts, and a character reference in a value counts as an entry.
- **Depth**: with limits, elements nest at most 128 deep (usvg parses, converts and anyrender_svg paints recursively: 900 levels overflowed a 2 MB test thread; usvg must not run deeper on a default-size thread), and groups that paint into a layer of their own (opacity, clip, mask, filter, blend) at most 64 deep, nested SVG images included (900 nested opacity groups painted 17-21 MB against a 231 KB charge). Deeper SVGs are refused.
- **Pixels**: usvg charges each raster in an SVG 8 B per pixel with its encoded data (decoded at every paint), bitmap emoji glyphs (CBDT, sbix) included.
- **Paint work** (third review): what anyrender_svg emits for a tree is not what the tree holds. A clip path or mask is drawn again for every element that uses it (158-160 MB), text in a clip path as glyph outlines (114 MB), and the renderer expands a stroke's dashes (a 0.0001 period: 354 MB, and minutes of CPU from 153 bytes). So the draw is bounded where it is emitted, not in usvg: blitz-paint puts a counting scene (`svg_work::Bounded`) between anyrender_svg and the renderer. It counts path segments (dashes expanded), layers (clip, mask, opacity, blend: 2,048 units; with a filter: 16,384) and glyphs (64). Fills and strokes also count the device pixels they cover in the band (one unit per 32; a stroke its length times its width, since each segment is rasterized), layers theirs (per 16, filtered ones per 2). A draw may emit 200,000 units, the draws of one band 400,000 together; past either, nothing more is emitted, the walk stops (our anyrender fork's `render_svg_tree_until`; before, anyrender_svg converted the rest of the tree for nothing) and the grey placeholder covers the image. What a tree's draw emitted at a scale is remembered (done, at least so much, or over), so it is not walked again in a band it cannot fit. A wall-clock backstop allows the SVG draws of a band 50 ms (1 s in debug builds); past it the rest are the placeholder, and a draw that ran out of time stays the placeholder at that scale, since weights can be wrong. The SVG draws of a whole frame may take 150 ms (3 s in debug builds), so a page cannot sit at a second per frame, and a tree that runs out of time with at least half a band's time to itself stays the placeholder at every scale. These timeouts make what is drawn depend on timing: on a slow or busy machine an SVG near the limits can be the placeholder where a faster one draws it. Stroked segments weigh 14 units (an outline and its tiles: a 70,000-segment stroked path held about 690 B a segment while painting), filled ones 2. A dash period under one device pixel is lengthened to it before the renderer expands it, so dashes cannot hang the CPU even within the budget. usvg's budget still bounds parse-time memory.
- **Placements**: each placement of an SVG image records its whole tree in the scene of the band it is painted in: 100 placements of a 1.5 KB file (charged 1.2 MB) on one row painted at 47.5 MB, one per row at 4.5 MB, and CSS backgrounds the same. So the SVG images one paint call (band) draws may cost together, each at its charge, the room left on the page (`BaseDocument::set_svg_paint_allowance`, set at each render from the ledger's arithmetic). A placement past it is the grey placeholder rectangle; the allowance starts again with each band, so scrolling never loses icons for good. Follow-up: rasterize each SVG once per drawn size into a cached, charged pixmap, so placements cost pixels instead of trees.
- **Re-review, measured** (host, release, the reviewer's harness, `Config::default()`):

  | file | before | after |
  |---|---|---|
  | `e2-text` (11 KB of nested entities), `<img>` load peak | 200 MB, shown | 65 KB, placeholder |
  | `e2-attr`, `<img>` load peak | 234 MB, shown | 65 KB, placeholder |
  | `e2-nodes` / `e2-nodes-190k`, `<img>` load peak | 28 / 31 MB | 59 / 62 KB, placeholder |
  | `p-opacity` (900 nested opacity groups), `<img>` paint peak | 19.7 MB | refused (placeholder) |
  | `p-filters`, `p-masks` (200 nested filters, masks), `<img>` paint peak | 6.3, 6.9 MB | refused (placeholder) |
  | `many-12`, 100 `<img>` on one row, paint peak | 47.5 MB | 5.2 MB |
  | `many-12`, 2,000 `<img>`, paint peak (time) | 182 MB (24.7 s) | 4.1 MB (0.15 s) |
  | `many-12`, 400 CSS backgrounds, paint peak | 182 MB | 5.2 MB |
  | `many-12`, 100 `<img>` one per row, paint peak | 4.5 MB, all drawn | 4.5 MB, all drawn |
  | third review: `x-comment-decoy`, `x-pi-decoy`, `<img>` load peak | 200 MB, shown | 65 KB, placeholder |
  | `y-clip-share` (3,000 users of a 3,000-point clip path), paint peak (time) | 158 MB | 2.8 MB (0.23 s) |
  | `y-mask-share`, paint peak (time) | 160 MB | 3.6 MB (0.20 s) |
  | `y-clip-text`, paint peak (time) | 114 MB | 2.8 MB (1.2 s) |
  | `y-dash-small` (period 0.01), paint peak | 27 MB | 3.3 MB |
  | `y-dash` (period 0.0001, 153 bytes), paint | 354 MB, over 15 minutes | 3.3 MB, 11 ms |
  | `y-dash-many`, paint | hung | 3.4 MB, 25 ms |
  | `p-filter-many` (2,000 blurred rects), paint peak | 7.6 MB | 2.7 MB |
  | fourth review: `w-grad-4k` (4,000 stops on 4,096 nodes), load peak | 203 MB | 5.6 MB, placeholder |
  | `w-grad-1k`, load peak | 52 MB | 7.7 MB, placeholder |
  | `w-area-4k` (4,096 translucent full-size rects), frame | 2.0 s | 10 ms |
  | `w-blend` (90 multiply groups), frame | 0.49 s | 9.5 ms |
  | `w-deco`, `w-wide-stroke`, frame | 120 ms, 49 ms | 68 ms (5 ms after), 51 ms |
  | `y-clip-text` x20 placements, first and second frame | 1.05 s and more | 26 ms, 4 ms |
  | `z-*` (entity values with `&#38;`, BOM, CR, tabs, quotes, `]>` in a value) | shown or refused | all refused |

  Frames are host release builds of a 1024 x 600 page, first frame (the second is faster: what was over its bound is not walked again).

- **`<use>` cycles** are left to usvg (owner decision; the old count refused them itself): usvg follows one to its depth limit and fails, so it shows as the placeholder. A `<use>` of its own ancestor usvg skips, and draws the rest.
- **Tuning item:** the inline charge is 3-4 times what usvg holds for ordinary icons and maps (menu icon: 7.2 KB charged, under 1 KB built; map: 2.9 MB, about 0.25 MB). It is sound, so it stays for now; the per-element and per-byte terms could come down once more pages are measured.
- **Measured** (host, debug, `Config::default()`: 9 MB page heap; peak allocation over the whole page load):

  | file | bytes | usvg alone, no budget (peak) | `<img>` page peak now | inline page peak now |
  |---|---|---|---|---|
  | `use-1e5` | 1,409 | 109 MB | 4.5 MB | 0.13 MB |
  | `use-1e6` | 1,654 | 139 MB (fails at 1M nodes) | 4.5 MB | 0.16 MB |
  | `use-big` | 2,544 | 139 MB (fails at 1M nodes) | 4.5 MB | 0.21 MB |
  | `nested` (SVG data in `<image>`) | 2,295 | 500 MB | 4.5 MB | 0.08 MB |
  | `rr-dup-id` | 1,504 | 109 MB | 4.5 MB | 0.14 MB |
  | `rr-two-href` | 1,954 | 109 MB | 4.5 MB | 0.14 MB |
  | `rr-nested-two-href` | 2,308 | 500 MB | 4.5 MB | 0.08 MB |
  | `rr-marker` | 121,425 | 241 MB | 8.4 MB | 2.6 MB |

  All are refused within 30-140 ms (release); before, the same files took 0.6-9 s. Charges of ordinary files: menu icon (198 B) 798 B as an image, 7.2 KB inline (+1.2 KB XML); logo with gradients (1,675 B) 10.7 KB and 61 KB (+12 KB); map with 300 paths (151 KB) 259 KB and 2.9 MB (+0.3 MB). usvg's estimate is above what the tree holds (map: 253 KB charged, 193 KB held; text: 2.1 MB for 1.7 MB) and its peak above the measured one.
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
- **On:** the desktop build (`embedded-browser-desktop`'s `js` feature, which its packages and CI build with; `svg` takes over from `svg-path` there). The sim stays as it was. Golden `svg-files` (feature `svg`) and `svg_image_tests::svg_files_are_shown_and_charged`.

