# M1: lay out text near the screen (plan)

Date: 2026-12-31. Roadmap node `eng-lazy-text-layout` (heap.md lever 7). Status: parked by the owner (see [Decision](#decision-2026-12-31-parked)); plan, not built. Measured on main `4cfa556` with Blitz fork `ac58987b` (lhns/blitz), Parley fork `d65fb091` (lhns/parley) and Taffy 0.16.0 from crates.io. wasm32-wasip1 under Node 25 on Windows, MiB written as MB and KiB as KB, as in docs/m1/heap.md.

## Short answer

- **What it does:** each inline formatting context keeps what layout needs from it (its size, baselines, line count, intrinsic widths and the inputs it broke its lines with) and drops its Parley `Layout` while it is far from the screen. Paint, hit testing and the tap highlight rebuild it on demand, with the same line breaks.
- **What it saves, measured today:** Parley holds 9-16 % of a Wikipedia page at the P4's cut (0.47-1.20 MB) and 46 % of `textpage`'s (2.99 MB). At the S3's cut it holds 3-4 % on Wikipedia (0.06-0.09 MB), because the S3 cut keeps little text.
- **What it shows:** after a ledger refit, about 0.8 MB more room on ESP32 and Home automation at the P4 cut. That is at most 40-70 KB more of each article, most of the 75 KB that Home automation still misses. `textpage` would show about whole. Einstein gains under 15 KB, and the S3 gains almost nothing on Wikipedia.
- **Cost:** about 650 lines in the Blitz fork plus 300 of tests, 40 in Parley, none in Taffy, and about 250 here plus tests. Risk is high: every reader of the layout must cope with its absence, and the rebuild must reproduce the measured lines exactly.
- **The node's estimate was high:** 1.6 MB at ESP32's cut and 80-140 KB more shown (2026-11-30). Today's fetch of ESP32 is cut at 132 KB, where Parley holds 1.20 MB. The estimate's over-charge at the cut is a larger lever (see [Decision](#decision-2026-12-31-parked)).

## Parley's share, before and now

`measure heap-attr <page>` (tools/measure/src/attr.rs) loads the page outside the engine (no cut), paints one 1024x600 screen and takes each owner's data out of every node. "Parley" is the whole `inline_layout_data`: the boxed `TextLayout` (260 B each), its text and its `Layout`. The Wikipedia pages were fetched again on 2026-12-31 with `testpages/fetch.sh`, so their node counts differ from November's.

**Whole page, retained after the first screen:**

| page | nodes / text layouts / text KB (now) | Parley MB, 2026-11-29 → now | share of retained, 2026-11-29 → now |
|---|---|---|---|
| textpage | 5846 / 1981 / 70 | 4.10 → 4.10 | 48 % → 48 % |
| bigpage | 2548 / 549 / 29 | 1.62 → 1.62 | 18 % → 18 % |
| Wikipedia Home automation | 6132 / 331 / 26 | 1.60 → 1.60 | 18 % → 18 % |
| Wikipedia ESP32 | 7779 / 1110 / 33 | 2.26 → 2.31 | 22 % → 22 % |
| Wikipedia Einstein | 29 070 / 1512 / 186 | not measured → 9.76 | — → 25 % (38.4 MB retained; never shown whole) |

**At the cut.** `heap-cap-page` gives the bytes of HTML each board shows. `heap-attr` then measures a byte prefix of that length, so these rows are approximate: the cut also drops hidden content, and the S3 rows are laid out at 1024x600, not 800x480.

| page | P4: shown of HTML KB | P4: Parley / retained MB | P4: engine peak at the cut MB | S3: shown KB | S3: Parley / retained MB |
|---|---|---|---|---|---|
| textpage | 74 of 101 | 2.99 / 6.55 (46 %), 1432 layouts | 7.68 | 12 | 0.45 / 1.20 (38 %) |
| bigpage | all 640 | 1.62 / 8.98 (18 %) | 9.23 | 152 (head only, 44 B of text) | 0 |
| Home automation | 243 of 318 | 1.09 / 6.61 (16 %), 239 layouts | 7.81 | 34 | 0.06 / 2.09 (3 %) |
| ESP32 | 132 of 352 | 1.20 / 7.50 (16 %), 762 layouts | 8.07 | 31 | 0.06 / 1.97 (3 %) |
| Einstein | 178 of 1889 | 0.47 / 5.18 (9 %), 379 layouts | 7.34 | 41 | 0.09 / 2.26 (4 %) |

- **On the P4, Parley is up to a sixth of a cut Wikipedia page.** A fit to the ESP32 and `textpage` rows gives about 1 KB per layout plus 31 B per character after levers 5 and 6. It predicts the other two rows within 25 %.
- **Retained is also the peak.** The layout phase is the same at the peak and after it (`textpage` 6.33 MB both), so Parley's retained bytes are its share of the peak too, and the cut's budget sees them.
- **The S3's cut leaves almost no text.** Wikipedia's stylesheet (about 1.3 MB) and DOM fill most of its 2 MB `page_heap`, so 0.6-1.7 KB of text is laid out.
- **The cut is set by the estimate, not by real bytes.** At the P4 cut, engine peaks are 7.3-8.1 MB, against 9 MB of `page_heap` plus the 0.42 MB fixed part. Freed Parley bytes therefore show more only once the styled bound's weights drop with them ([Ledger](#ledger-and-the-measured-check)).

## Approach

1. **Split `TextLayout` into a summary and an optional layout.** `blitz_dom::node::TextLayout` (node/text.rs) keeps `text`, `content_widths`, `block_offset`, `span_cb_flags` and `content_box_subpixel_offset`. Its `layout: parley::Layout<TextBrush>` becomes `layout: Option<Box<Layout>>`, boxed so that an evicted block does not keep the `Layout` struct's roughly 220 inline bytes. A new `LineRecipe` records what the last `PerformLayout` broke the lines with, and what it produced:
   - inputs: `max_advance`, the resolved text indent, the inline box sizes (width, height, baseline per box), the scale, a font epoch, and the per-line slots when floats were beside the block (see [Floats](#same-lines-on-rebuild));
   - outputs: content width and height, first and last baseline, line count, the trailing empty line flag, the span flags, and a 32-bit hash of the line break offsets;
   - about 60-100 B per block plus 12 B per inline box. The text stays (1 B per character): selection, `is_inline_box_char` and the debug dump read it, and rebuilding it from the DOM would need a full `build_inline_layout_into` anyway.
2. **Shape during layout, not before it.** Today `resolve_deferred_tasks` (resolve.rs) shapes every dirty inline root before `resolve_layout` runs, so the first resolve holds every layout at once. That peak is what the cut and the 12 MB cap see.
   - Construction (`collect_layout_children` in layout/construct.rs) now queues the node with an empty layout and a stale recipe.
   - `compute_inline_layout_inner` (layout/inline/layout.rs) calls `ensure_text_layout(node)` before it takes the layout. That builds with `build_inline_layout_into` (layout/inline/build.rs) and `shrink_to_fit`, as `resolve_deferred_tasks` does now.
   - After the pass, a built layout is kept only if the node is pinned (inside the window at the last sweep, or in a fixed box) or the pass's keep budget has room. Otherwise it is dropped as soon as the parent has placed it.
   - Tables, flex and grid measure a child several times (min-content, max-content, final). A pass-scoped keep budget (proposed 256 KB, counted with a new Parley `Layout::heap_bytes`) holds recent layouts, so repeat probes do not reshape. Blocks are visited in document order, so on a first load at scroll 0 the budget keeps the top of the page.
3. **Taffy's cache covers most relayouts.** Taffy lays out block children with a definite width and an indefinite height (`AvailableSpace::MaxContent`, taffy 0.16 compute/block.rs). An ancestor's relayout at the same width therefore gives an evicted block the same inputs, and its cache answers.
   - This covers the keyboard (`set_view_height` changes only the height; `flush_pending_device_changes` clears no node cache unless viewport units restyle), images arriving above, and a restyle of a container.
   - A miss reaches the block only when its own content or width changed, or when a parent with a percentage height changed. Both need a new layout anyway.
   - A recipe fast path in `compute_inline_layout_inner` (answer from the recorded size when width, indent and floats match) is kept as an option for step 4. Build it only if the counter on `build_inline_layout_into` shows misses (about 120 lines).
4. **Evict outside a window, rebuild inside it.** The engine calls two new `BaseDocument` methods:
   - `materialise_text(rect)` builds the layouts of inline roots whose border box (page coordinates, from `final_layout` and the containing-block chain, as `engine::page_position` does) meets `rect`;
   - `evict_text(keep: rect)` drops the others. It walks a list of the roots that hold a layout, not the whole slab.

   The engine materialises before each band raster (`raster_at` in engine/render.rs) and before a tap is hit-tested (input.rs `hit_scroll` and the press path). It evicts at the end of a tick, after the paint, and only when the scroll moved by more than a band or a layout ran.

## Readers of the layout

Every reader of `ElementData::inline_layout_data` at the pinned revisions, and what changes for it:

| reader | file: function | reads | change |
|---|---|---|---|
| inline layout | blitz-dom layout/inline/layout.rs: `compute_inline_layout_inner` | the whole layout | `ensure_text_layout` first; records the recipe; the break loop moves into a shared `break_lines_with(recipe)` |
| construction | blitz-dom resolve.rs: `resolve_deferred_tasks`; layout/construct.rs (takes the old layout for reuse) | builds | stops shaping; keeps the summary, marks the recipe stale |
| intrinsic sizes | node/text.rs: `TextLayout::content_widths`; layout.rs (`calculate_content_widths` in the width path) | layout | cached value in the summary; rebuild when cleared |
| cache invalidation | node/node.rs: `invalidate_layout_cache` | clears `content_widths` | also marks the recipe stale |
| style flags | node/node.rs (`span_cb_flags` into Taffy style flags, ~l.1337) | summary | none |
| writing-mode pass | layout/writing_mode.rs (~l.324, sets `content_box_subpixel_offset`) | summary | none (feature off here) |
| font loads and scale changes | layout/damage.rs: `invalidate_inline_contexts` (`is_some()` as the inline-root test; called from document.rs on a font load and on a scale change) | presence of the summary | none: it damages every inline root, which rebuilds them; bump the font epoch |
| shadow DOM | shadow/mod.rs (~l.876, sets `None`) | — | none |
| hit testing | node/node.rs: `hit_inner` (cluster under the point, finds the link span) | layout | materialised by the engine before a tap; without a layout, return the inline root itself |
| text offset | node/node.rs: `text_offset_at_point`; document.rs: `find_text_position` | layout | as hit testing |
| fragment boxes | node/node.rs: `inline_fragment_boxes`; document.rs: `inline_fragment_rects`, `get_client_rects`, `get_client_bounding_rect`; node.rs: `offset_top_left` | layout | `None` without a layout; the engine's tap highlight (`get_client_bounding_rect` in input.rs) is on screen, so materialised |
| selection | document.rs: `get_selected_text`, `get_text_selection_ranges` | `text` only | none. Selection painting (blitz-paint text.rs `draw_text_selection`) is on screen. The engine wires no text selection |
| paint | blitz-paint render.rs: `draw_inline_layout` (~l.1131, panics on `None`), the stroke path (~l.508), the list marker's baseline (~l.1297) | layout | skip and record the node in a miss list (engine materialises and repaints the band); the marker reads the summary's first baseline |
| debug dump | blitz-dom debug.rs | lines | print the recipe when absent |
| text fields | `TextInputData.editor` (`PlainEditor`, its own layout, built in construct.rs ~l.969) | not this field | none: fields keep their editor layout |
| accessibility | blitz-dom accessibility.rs | does not read it | none (feature off here) |
| anchors | scrolling.rs: `scroll_into_view` (also for `#fragment` links) | `final_layout` only | none |
| JS geometry | embedded-browser dom/facade.rs: `border_box`, `content_box` (`getBoundingClientRect`, `getClientRects`, `offsetTop`, ResizeObserver in embedded-browser-js host/web.rs, window.rs) | `final_layout` only | none |
| the cut | embedded-browser cost/estimate.rs: the walk | DOM text | none |
| ledger counts | cost/estimate.rs: `page_counts` (alloc-tag) | `text.len()`, `layout.len()` | line count from the recipe |
| heap-attr | tools/measure/src/attr.rs: `text_stats`, the Parley row | layout | count kept layouts and summaries as separate rows |

Taffy needs no change. `compute_cached_layout` (taffy 0.16 compute/mod.rs) returns a cache hit before Blitz's `compute_inline_layout` runs, so an evicted block is reached only on a miss. On a miss it is rebuilt (see approach item 3 for when misses happen). Taffy's 9-entry measure cache per box stays as it is (lever 9 is separate).

## Same lines on rebuild

A rebuild must give the lines that the layout measured: paint draws them inside a box whose height came from them. Two things make that hold.

1. **Same inputs:**
   - text and styles: any change reaches the node as damage, which rebuilds it and runs layout again;
   - fonts: fonts are `'static`; a font load damages every inline root (damage.rs), and the font epoch catches a missed case;
   - scale, max advance, indent and inline box sizes: from the recipe.
2. **Same code:** the rebuild calls the same `break_lines_with` as layout, in the same order, single-threaded, so the f32 sums are bitwise the same.

The rebuild checks the line count and the break hash against the recipe. A mismatch is a `debug_assert` in tests; in release it logs once and marks the node for relayout, so a wrong height is fixed one tick later rather than painted.

**Floats.** The repo builds blitz-dom with `floats`. Lines beside a float are broken into per-line slots from the pass's `BlockContext` (`set_line_slot`, `retry_line_slot`), which no longer exists at paint time, and inline floats are placed during the break. Two options:

- **v1, pin:** a block whose last `PerformLayout` used a float slot or placed an inline float never drops its layout. On Wikipedia that is the paragraphs beside the infobox and the thumbnails: a few percent of blocks (to be counted in step 1).
- **v2, record:** store each line's final slot (x, max advance, y) and replay them, appending inline floats as zero-size boxes without placing them. About 100 lines more.

Proposed: v1 first.

## Window and the strip cache

- **Proposed window:** the strip cache's window, `window()` in engine/render.rs (the screen plus `Config::cache_margin()` rows above and below; 1800 rows on the P4, 3 screens). Prefetch rasters every band in it during idle ticks, so a smaller text window would rebuild each block once for prefetch and again for any re-raster of a damaged cached band.
- **Alternative:** keep layouts only for the visible rows plus one band, build them for any band raster outside that, and drop them after the tick (a small LRU covers a block that spans bands). This holds about a third of the bytes and shapes more on damage and taps in the margin.
- **Cost of the rebuild:** `textpage`'s whole layout phase, shaping included, is 375 M instructions for 52-60 KB of text (`speed-baseline.toml`). That bounds shaping at about 7 M instructions per KB of text, and one screen of `textpage` holds about 1.5 KB.
  - A screen's rebuild is then at most about 10 M instructions (25-50 ms at 400 MHz, IPC 1-0.5), against 336 M for the screen's raster.
  - The 5-band catch-up after a drag (57 M) gains at most about 3 M.
  - Drag frames stay blits.
- **Order on scroll:** evict first, then materialise, so the bytes never hold two windows.

## Ledger and the measured check

- **The styled bound must be refit** (truncate.md, "Re-fitting"). Without a refit, the cut stays where it is and only the real bytes fall: `page-gap`'s charged/real ratios rise and `heap-cap` peaks drop, with the same shown KB.
- **Weights to refit:**
  - shown text byte (41 B);
  - per shown box (2910 B) and anonymous block (3000 B), which hold a layout's per-block cost.
- **New term, the window:** the Parley bytes the window can hold. It is a board constant from the densest measured window (about 0.3 MB on the P4, 0.1 MB on the S3, to be fitted).
- **Kept:** the longest-block term (48 B per byte) stays, because a block in the window is laid out whole. The glyph and renderer terms are unaffected.
- **ADR 0030, measured check:**
  - The paint gate reads `real + paint_headroom` before a render. Layouts materialised in `raster_at` would land in the render's peak and inflate `paint_headroom`. Materialise before the gate's reading instead, as its own step, so they are in `real` and charged by the window term.
  - `under = real − made` falls with lazy layout (the estimate over-charges more), which the measured budget already treats as credit only for the paint.
  - A rebuild transient is at most one window and passes `under` only at a settled reading.

## Risks

- **Correctness:** a reader missed or added upstream later panics or paints nothing. The miss list and the line hash make both visible in tests, and the `None` arms keep release builds from panicking.
- **Peak not lowered:** if shaping stays in `resolve_deferred_tasks`, only the live heap falls, as with lever 1, and the cut gains nothing. Step 4 below is the one that pays.
- **Reshaping storms:** a font load or a scale change already reshapes every block today (`invalidate_inline_contexts`). A viewport width change or a parent with a percentage height misses the cache of every block below it. Today that re-breaks lines; with lazy layout it also reshapes the evicted blocks, up to the whole layout phase (375 M instructions on `textpage`, about 1-2 s on the P4).
- **Tables at load:** table cells, and flex and grid items, are probed for their min-content and max-content widths before any is placed. Past the keep budget, each probe reshapes the cell, so a long table shapes its cells two or three times. `textpage` has tables, and cross-p4 gates `layout_us` at 15 %. Size the keep budget in step 4 against it.
- **P4 scroll cost:** small by the bound above, unmeasured until the speed suite has a scroll case. `layout_us` may also rise where the first screen is shaped twice (once in layout past the keep budget, once in paint).
- **Fork drift:** the change touches upstream Blitz's busiest file (layout/inline/layout.rs, 1400 lines) and every text reader. Keep the break loop extraction as its own commit, so a rebase has one conflict point. A Parley API change to `BreakLines` would land there too.
- **Taffy cache:** if the optional fast path is built, it must not answer when floats moved over the block. It must query the block context over the block's whole recorded height, not just its first line.
- **Ledger refit:** the weights move for every page. The fit set (129 pages) must be re-measured, and the gain lands only with the refit.
- **Measured check:** the materialise step adds a reading-to-render gap. It must run before the gate's reading, or `paint_headroom` grows by a window on every scroll.

## Expected gain

The net gain at a cut is Parley's bytes there, less:

- the summaries and text (about 100 B per layout plus 1 B per character);
- the window charge (0.3 MB on the P4).

Shown KB use the rates measured for a 1 MB larger `page_heap` (truncate.md, "Evaluated, not built"): 50-90 KB per MB for the Wikipedia rows, and `textpage`'s own 10 KB per MB (87 → 97 KB). These are upper bounds: the refit is set by the fit's tightest shapes, so the text weights may fall by less than Parley's bytes.

| page (P4) | Parley at the cut MB | summaries and text MB | net MB | more shown |
|---|---|---|---|---|
| textpage | 2.99 | 0.19 | 2.5 | about 25 of the 27 KB left: about whole |
| Home automation | 1.09 | 0.04 | 0.75 | 38-68 KB of the 75 KB left |
| ESP32 | 1.20 | 0.09 | 0.8 | 40-73 KB (132 → 172-205 of 352 KB) |
| Einstein | 0.47 | 0.04 | 0.13 | 7-12 KB |

- **S3:** Wikipedia's 0.06-0.09 MB at the cut is less than its window, so it gains nothing. `textpage` nets about 0.35 MB of its 2 MB, roughly 12 → 15 KB.
- **Whole pages:** pages that already fit (bigpage, 9.23 MB at the P4 cap) gain about 1.2 MB of headroom for scripts and images.

## Test plan

- **Blitz fork, unit tests** (blitz-dom, next to layout/list.rs's):
  - **Rebuild equals the measured lines.** Lay out a set of documents, take each layout, rebuild from the recipe, and compare lines, glyph positions and the hash. The documents cover plain paragraphs, `text-indent` (percent and hanging), `text-align: justify` and `text-align-last`, inline-blocks and images, `<br>` at the end, `white-space: pre`, bidi, list items with inside markers, and v2 floats.
  - **Cache hits:** a parent relayout with an unchanged width calls no shaping (a counter on `build_inline_layout_into`); a width change reshapes.
  - **Readers without a layout:** paint records a miss and does not panic; hit testing returns the inline root; `inline_fragment_boxes` returns `None`.
- **Parley fork:** `Layout::heap_bytes` equals the allocator's count for a few layouts.
- **Engine tests** (crates/embedded-browser):
  - Reference frames are pixel-equal with lazy text on and off on the corpus pages and at three scroll positions.
  - Scroll a page down and back, then tap a link in a block that was evicted: it navigates, and its highlight rect equals the eager build's.
  - Show and hide the keyboard on `textpage`: no block is reshaped (Taffy's cache answers).
  - The miss list stays empty during all of these.
  - `page_counts` is unchanged.
- **CI gates:**
  - **heap-cap:** before the refit, the same shown KB with lower peaks; after it, the new shown KB, under both caps and the S3 tier, the keyboard rows included.
  - **page-gap:** ratios only rise before the refit (the gate is a floor). Re-record them with the refit.
  - **cross-p4:** the speed suite within 15 %, or re-baselined with `--write` when the cost is intended.
- **Scroll cost:**
  - Add a case to the speed suite (bench.rs): scroll `textpage` by a screen per tick for 10 screens, report the shaping instructions per tick and the catch-up per band, with lazy text on and off.
  - On the host, `heap-attr --scroll` prints the live bytes per screen, which should stay flat at the window's size.

## Size and build order

| crate | lines (code + tests) |
|---|---|
| blitz-dom (lhns/blitz) | about 650 + 300: summary and recipe 120, shared break loop with recording 250, lazy construction and keep budget 120, materialise and evict 120, readers 60; the optional fast path 120 more |
| blitz-paint | about 40 + 50 |
| parley (lhns/parley) | about 40 + 20 (`heap_bytes`) |
| taffy | 0 |
| embedded-browser | about 150 + 250: engine calls, config, `page_counts`, ledger window term |
| tools/measure | about 60: `heap-attr` rows, the speed-suite scroll case |

Each step bumps the fork pins in a PR of its own and keeps CI green:

1. **Recipe, no eviction.** Extract the break loop and record the recipe and line hash on every `PerformLayout`. Add the rebuild-equals test, and count the blocks pinned by floats on the fetched pages. No behaviour change.
2. **Optional layout.** Readers tolerate `None`, and `materialise_text`/`evict_text` exist but nothing calls them. Paint has the miss list. No behaviour change.
3. **Engine eviction behind `Config::lazy_text` (off).** The engine calls materialise and evict, with the pixel-equality and tap tests. The gates run with it on in a scratch run.
4. **Shaping inside layout and the keep budget.** This is the step that lowers the peak. Measure with `heap-attr` and `heap-cap`, count reshapes per load (tables) and per relayout (the fast-path question), and add the speed-suite scroll case.
5. **On by default.** heap-cap peaks fall with the same shown KB. If cross-p4's `layout_us` rises past 15 % (tables probed past the keep budget), raise the budget or re-record the baseline with the owner's consent.
6. **Ledger refit** with the window term. The shown KB rise, and heap.md and truncate.md are updated.

## Decision (2026-12-31): parked

Not built now. The gain is modest (about 0.8 MB at the P4 cut on long articles, almost nothing on the S3) and shows only after a ledger refit. The patch adds about 1000 lines of drift against a fork file upstream changes often. The estimate's over-charge at the cut (1.3-2.1 MB on the same pages) is the larger and cheaper lever, so that comes first.

If it is revived, take these answers: the strip window as the keep window, float-adjacent blocks keep their layouts in v1, and the ledger gets a fitted window constant per board.

## Owner decisions (as asked before the decision)

1. **Worth it?** The gain is about 0.8 MB at the P4 cut on text-heavy articles and nothing on the S3, at high risk to a fork file that upstream changes often. At the same cuts, engine peaks are 7.3-8.1 MB against 9.4 MB of budget. Part of that gap is the paint headroom (256 KB) and reserves, so the estimate's over-charge is up to 1.3-2.1 MB. `eng-real-bytes-at-cut` (parked) or a 10 MB `page_heap` may show as much for less code.
2. **Window:** the strip window (proposed) or the visible rows only.
3. **Floats:** pin (v1, proposed) or record per-line slots (v2).
4. **Ledger:** a fitted window constant per board (proposed) or a term from the board's window rows.

## Reproduce

```sh
# fetched pages: testpages/fetch.sh with fetch lines for Home_automation, ESP32, Albert_Einstein
cargo build -p measure --release --target wasm32-wasip1
W=target/wasm32-wasip1/release/measure.wasm
MSYS_NO_PATHCONV=1 node tools/measure/wasi-run.mjs $W heap-attr /repo/testpages/fetched/wikipedia-esp32.html --scroll
MSYS_NO_PATHCONV=1 node tools/measure/wasi-run.mjs $W heap-cap-page /repo/testpages/fetched/wikipedia-esp32.html --cap-mb 12 --total-cap-mb 18
MSYS_NO_PATHCONV=1 node tools/measure/wasi-run.mjs $W heap-cap-page /repo/testpages/fetched/wikipedia-esp32.html --s3 --cap-mb 4 --total-cap-mb 18
# at the cut: head -c <shown> of the page into testpages/fetched/, then heap-attr on it
```
