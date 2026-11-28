# M1 heap: where it goes and which pages fit

Date: 2026-11-28. Roadmap node `eng-m1-heap-text-pages`. All numbers are wasm32-wasip1 (32-bit layout, docs/m0/host-results.md), in MiB written as MB, as in the rest of the repo.

## Verdict

- **P4, 12 MB:** short real articles and app-style pages fit; medium and long articles do not.
  - **The budget:** about 11.2 MB once allocator overhead (0.5-0.8 MB) is set aside.
    - A Wikipedia-style page (about 1200 CSS rules, 2 MB of decoded images, raster) spends about 4.3 MB before any DOM or text.
    - That leaves about 7 MB for 0.55 KB per DOM node (its share of boxes and markers included) + 2.5 KB per text block + 52 B per character (rule of thumb below).
  - **Fits:** about 6 k nodes with up to about 500 text blocks and 30 KB of text.
    - The fetched Wikipedia "Home automation" article (6.1 k nodes, 325 blocks, 26 KB) uses 5.5 MB of that and peaks at 10.16 MB.
    - A page with little CSS and no images fits up to about 1200 blocks and 50 KB of text at 4 k nodes.
  - **Medium article does not fit:** "ESP32" (7.7 k nodes, 1075 text blocks, 33 KB of text) would need 8.6 MB of the 7. It peaks at 12.50 MB even with the levers below.
  - **Long article is out of reach:** "Albert Einstein" (28 k nodes, 182 KB of text) needs about 44 MB, 34 MB of it without its images (`heap-attr`, no engine limits).
- **S3, 4 MB:** dashboards, link lists and small articles only (1.3-3.2 MB). No Wikipedia-style page fits: their DOM, CSS and images alone take 4-6 MB.
- **Pages that fit:** the Blitz fork changes below would let medium articles fit on the P4. Long articles need lazy text layout and a smaller DOM; they stay out of scope for 12 MB.

## Gate numbers, before and after

Measured with `measure heap-cap` (the CI gate: core API, load, settle, one screen in 32 px bands). Fetched pages come from `testpages/fetch.sh`. Two more articles were fetched the same way but are not committed: https://en.wikipedia.org/wiki/ESP32 and https://en.wikipedia.org/wiki/Albert_Einstein (2026-11-28; change the two `fetch` lines in a copy of the script).

| page | DOM nodes | text blocks / text KB | before MB | after MB | live after load, before → after MB |
|---|---|---|---|---|---|
| dashboard | 299 | — | 1.37 | 1.29 | — |
| article | 607 | — | 3.90 | 3.17 | — |
| links | 848 | — | 1.91 | 1.66 | — |
| hn-front (fetched) | 1216 | — | 2.37 | 2.20 | 1.83 → 1.66 |
| bigpage | 2548 | 549 / 30 | 11.45 | 10.54 | 10.59 → 9.25 |
| wikipedia-home-automation (fetched) | 6113 | 325 / 26 | 11.04 | 10.16 | 10.38 → 9.51 |
| **textpage** (new, informational) | 5846 | 1981 / 71 | 14.34 | 13.71 | 13.88 → 9.17 |
| wikipedia-esp32 (local) | 7656 | 1075 / 33 | 13.55 | 12.50 | 12.74 → 10.88 |
| wikipedia-einstein (local) | 28 043 | 1460 / 182 | 13.61 (parse, then rejected) | 13.61 | — |

- **Einstein, a defect:** it is over the 20 k `dom_nodes` limit, so the engine shows a placeholder. But the limit is checked after a full parse, and the parse alone peaks at 13.6 MB. A 1.9 MB document within `Limits::default()` thus goes over the 12 MB cap before it is rejected (roadmap `eng-defect-parse-before-node-limit`).
- **textpage:** a new committed page (`testpages/textpage.html`, generated) with 6 k nodes of paragraphs, lists and tables and a 1 KB stylesheet. `heap-cap` reports it but never fails on it. The gate stays at 12 MB for the other pages.

## Where the heap goes

`measure heap-attr <page>` (new, `tools/measure/src/attr.rs`) loads a page with style and layout in their own allocator phases. After the first screen it takes each owner's data out of every node and charges the freed bytes to that owner. It bypasses the engine, so its Parley numbers are before compaction.

| retained MB | textpage | bigpage | wiki home automation | wiki ESP32 |
|---|---|---|---|---|
| Parley text layouts | **8.15** | 2.81 | 2.47 | 4.27 |
| list markers (a Parley layout per `li`) | 1.18 | 0.35 | 0.28 | 0.34 |
| Taffy (boxed cache and layouts per box) | 1.25 | 0.37 | 0.50 | 0.87 |
| Stylo per-element data | 0.01 | 0.21 | 0.56 | 0.33 |
| DOM, stylist, rule tree, CSS, decoded images, contexts | 2.81 | 6.52 | 6.05 | 6.43 |
| of which decoded images (from the images phase) | 0 | 1.72 | 1.82 | 1.83 |
| of which CSS | ~0 | 2.79 (measured: variant without its 2541 rules) | ~1.3 (derived: 1161 rule blocks × 1.1 KB) | ~1.3 (derived, same sheet) |
| total retained | 13.68 | 10.48 | 10.17 | 12.55 |

The phases tell the same story. textpage spends 2.0 MB in parse, 0.1 MB in style and 11.5 MB in layout. bigpage spends 4.3 MB in parse (1.9 MB without its CSS), 0.6 MB in style, 1.7 MB in images and 3.8 MB in layout.

- **Parley dominates text-heavy pages.** A scratch build of Parley with a per-buffer dump (never committed) gives these figures for textpage's layouts.
  - **Buffer sizes:** the layouts hold 7.56 MB of buffer capacity but use only 3.56 MB.
  - **Per character, 52 B:** 24 B of `ShapedCluster`, 12 B of `Character`, and 16 B of `Glyph` slots that `ShapedText::reserve` sets aside per character but simple text never fills (1.09 MB, all unused).
  - **Per block, about 2.5 KB:** styles, style metrics, runs, items, lines, line items, shaped runs and font instances. Most blocks have one line and one or two runs, but each `Vec` grows to Rust's minimum capacity of four, so about three quarters of this is slack.
  - **Fit:** textpage, a variant with the same blocks and 3x the text, and a variant with the same text in 61 blocks fit 2.5 KB per block + 51 B per character to within 0.5 MB.
- **List markers:** about 2.4 KB per `li`. Each outside marker ("•") is a full Parley layout.
- **Taffy:** about 0.4 KB per box. `LayoutData` holds Taffy's 9-entry measure cache and two `Layout`s, boxed per element.
- **Stylo keeps little per element:** style sharing keeps per-element data at 0-0.6 MB. Its cost is the CSS.
  - **About 1.1 KB per rule,** mostly parse (2.4 MB) rather than the cascade data (0.4 MB) for bigpage's 2541 rules. Quote CSS cost per rule, not per KB: Wikipedia's 208 KB sheet has 1161 rule blocks.
- **DOM:** about 0.35-0.55 KB per node (Node 128 B, ElementData 208 B, attributes, text). Data-URI `src` attributes stay in the DOM: 0.37 MB on bigpage.
- **Fonts:** font bytes are `'static`, and the collection takes under 1 KB. Shaping has no separate cache; per-layout font instances are counted under Parley.
- **Images:** decoded at intrinsic size, held once by Blitz's image cache. vello_cpu kept a second, premultiplied copy for up to 64 band-frames (see the levers).
- **Fixed cost:** an empty page peaks at 0.4 MB (UA stylesheet, Stylo globals).
- **Raster:** 0.3-0.9 MB for one screen in 32 px bands; scrolling a whole page adds up to about 1.2 MB.

## Why Wikipedia was 10.5 MB and the 6 k-node pages 20-27 MB

- **Node count is the wrong measure.** The fetched article has 6.1 k nodes but only 325 laid-out text blocks and 26 KB of text. Most of its nodes are inline markup, references and hidden menus: `display: none` elements get no layout.
- **Text-heavy pages of that size cost far more.** PR #13's pages were not committed, so they could not be re-measured. Pages of the shape it describes (6 k nodes of tables, lists and paragraphs) were rebuilt here:
  - textpage (about 2000 blocks, 71 KB of text) peaks at 14.3 MB;
  - the same page with 3x the text peaks at 22.0 MB;
  - 27 MB was not reproduced.

  At 2.5 KB per block plus 52 B per character, that range follows from the text alone. On 64-bit, textpage grows from 14.3 to 16.8 MB.
- **The fetched page is still the same page:** 6113 nodes and 10.53 MB on M0's `heap` path. The gate path, which runs through the engine, read 11.04 MB before this work.
- **It is not representative of Wikipedia:** it is a short article. ESP32 peaks at 13.55 MB and Einstein needs about 44 MB.

**Rule of thumb (32-bit, at peak):**

> 0.4 MB + 0.45 KB per DOM node + 1.1 KB per CSS rule + 2.5 KB per text block + 52 B per character + 2.4 KB per list item + 0.4 KB per box + 4 B per decoded image pixel + 0.5 MB raster, plus 0.5-0.8 MB allocator overhead on the device.

It predicts textpage, bigpage and the home-automation article 2-9 % low.

## Levers

Savings are at the gate peak unless marked "live", which means the live heap after load: the headroom for scrolling, JS and late images. "Est." means not measured.

| # | lever | where | saves | invasiveness |
|---|---|---|---|---|
| 1 | Compact Parley layouts right after each `resolve()` (swap in an exact-size clone) | our code, **done** | peak 0.6-1.05 MB (with lever 2); live 1.3 MB (bigpage), 1.9 MB (ESP32), 4.7 MB (textpage) | low: 14 ms per 2000 layouts (wasm under Node on the host), only for layouts rebuilt since the last resolve |
| 2 | Bound vello_cpu's image cache to the current band | our code, **done** | 0.1-0.3 MB while scrolling (`heap-attr --scroll`); about 0.07 MB on the first screen | low: images are converted again when they come back into view |
| 3 | Lower `Limits::dom_nodes` toward the heap (about 8 k), with a cheap tag count before parsing | our code, not done (limit is an owner call) | avoids the 13.6 MB parse peak on pages that are rejected anyway | low |
| 4 | Band height | our code (config) | measured: 0 at the peak for 16 px, since the render no longer sets the peak; 64 px adds 0.24 MB on Home automation | keep 32 px |
| 5 | Shrink Parley buffers as they are built, so the peak drops too, not only the live heap | Blitz fork (clone after build and after line breaking), or a Parley fork with `shrink_to_fit` and no per-character glyph reserve | est. 4.0 MB (textpage), 2.0 MB (ESP32), 1.2 MB (bigpage), 0.9 MB (home automation) | low to medium |
| 6 | Shared or shape-drawn list markers instead of a Parley layout per `li` | Blitz fork | 1.1 MB (textpage), 0.3 MB (ESP32), 1.7 MB (Einstein), measured as the marker share | medium |
| 7 | Lazy text layout: keep each block's measured size, drop its Parley layout off-screen, rebuild near the viewport | Blitz fork | est. most of Parley: 7.5 MB (textpage), 4 MB (ESP32) | high: layout, paint, hit testing and selection all read the layout |
| 8 | Smaller per-character Parley data (narrower `ShapedCluster`, drop `Character` after line breaking for non-editable text) | Parley fork | est. 30-50 % of 36 B per character: 1.3 MB (textpage), 3 MB (Einstein) | high |
| 9 | Smaller Taffy cache per box (fewer measure slots, unboxed for leaf boxes) | Taffy and Blitz fork | est. 0.5 MB (textpage), 0.4 MB (ESP32) | medium |
| 10 | Drop CSS rules whose key selector names a class or id the document lacks | our code (net layer) or Stylo fork | est. up to 1 MB on Wikipedia; none on bigpage, which uses its classes | medium: needs a CSS tokenizer; wrong once JS adds classes |
| 11 | Decode images at display size | Blitz fork | small on Wikipedia (thumbnails are 1x); large for oversized images | medium |

- **Lever 1 cannot move the peak of the first resolve.** Parley's slack exists from the moment Blitz builds the layout until `resolve()` returns.
  - It still lowers the gate peak, because the engine's per-box bounds, painting and later resolves (image arrivals) all happen after compaction.
  - It runs before the bounds are collected. Running it after them gave 0.05-0.25 MB higher peaks.
  - It frees 1.3-4.7 MB of live heap.
  - Lever 5 is the same saving taken at the peak.
- **No Blitz feature flag helps:** the build already runs without system fonts, ICU, SVG, a11y and the rest (docs/m0/host-results.md).

### Fork changes needed (lhns/blitz; lhns/parley where noted)

1. **Build-time compaction (lever 5)**, Blitz only:
   - In `resolve_deferred_tasks`, after `build_inline_layout_into`, replace `layout.layout` with `layout.layout.clone()` and shrink `layout.text`.
   - After the inline layout pass breaks lines (`RunMode::PerformLayout`), do the same for the line buffers. A `Layout::shrink_to_fit` would be cheaper than a clone and needs lhns/parley.
   - In the same Parley fork, drop the glyph slot that `ShapedText::reserve` adds per character, or trim it after shaping. That slot is 1.09 MB of nothing on textpage.
2. **Markers (lever 6):**
   - In list-item construction, stop building `ListItemLayoutPosition::Outside(Box<Layout>)` per item for `disc`/`circle`/`square`.
   - Paint those as shapes sized from the item's first-line metrics. Alternatively, keep one shared layout per (marker string, font, size) behind an `Arc`.
3. **Lazy text (lever 7):**
   - Make `TextLayout::layout` optional, keeping text, styles, content widths and the last line-broken height per width.
   - Rebuild it on demand in paint, hit testing and selection for blocks within about one screen of the viewport, and drop it when the block scrolls out.
   - The Taffy measure function must answer from the cached height when the width is unchanged.

## What was implemented

- **`crates/embedded-browser/src/engine.rs`**, both levers measured above:
  - `compact_text` runs right after every `doc.resolve()`. It recognises a fresh layout by its text's spare capacity, and misses the rare fresh text that exactly fills its buffer.
  - `new_renderer` gives vello_cpu an image cache with no byte budget.
- **`tools/measure`:**
  - `heap-attr` (with `--scroll`), plus `style` and `layout` allocator phases.
  - `heap-cap-page` also prints `settled_peak` and `settled_live`, and takes `--band`.
  - `heap-cap` runs textpage as an informational case under a 64 MB cap.
- **`testpages/textpage.html`:** generated by `generate.py`. The other pages are unchanged byte for byte. No golden, no reference.

Reproduce:

```sh
cargo build -p measure --release --target wasm32-wasip1 && cargo build -p measure --release
MSYS_NO_PATHCONV=1 ./target/release/measure heap-cap --wasm target/wasm32-wasip1/release/measure.wasm
MSYS_NO_PATHCONV=1 node tools/measure/wasi-run.mjs target/wasm32-wasip1/release/measure.wasm heap-attr /repo/testpages/textpage.html --scroll
```
