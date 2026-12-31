# M1: cut a too-large page short instead of rejecting it

## Current behaviour (as of 2026-12-29; constants from `crates/embedded-browser/src/cost/` and `Limits::default()`)

A page that would not fit the engine heap is cut short, not rejected, and ends with a note ("Page cut short ... showing the first N KB of M KB").

- **Budget:** `Limits::page_heap` is 9 MB (12 MB engine heap = 2.0 MB fixed + 9 MB + 1 MB margin). The fixed part measured 0.42 MB on 2026-12-28 (the document's own part and the renderer's band buffers); the paint's scratch is inside `page_heap` (ADR 0030, amendment 2026-12-28), so the rest of the 3 MB is margin. `Limits::dom_nodes` (20 000) is a backstop stop. `Limits::js_heap` (1.5 MB) is held back from `page_heap` on pages whose scripts run.
- **Parse:** html5ever runs in chunks (Blitz fork `from_html_until`) and stops when a cheap bound on the parsed and styled tree reaches the budget: 770 B per node, 2 B per text byte, the inline sheets' bound (665 B a rule and 4 B a byte of CSS until their texts are counted; docs/js/budget-gap.md, "Style sheets against their bytes"), plus the larger of the document's bytes and the stylesheet reserve (2 MB); or when `dom_nodes` is reached.
- **Cut:** at the first resolve, once linked stylesheets (and other subresources, or 2 s) are in, Stylo styles the tree and `cost/` walks it in document order. It cuts at the block that holds the first node over the budget, drops the rest, appends the note and lays out once. Every later resolve checks again.
- **Styled bound weights (bytes):** node that makes nothing 380 (900 more for an element that is itself `display: none`); shown inline element 1610; shown box 2910; `::before`/`::after` 1260; whitespace-only text node 280; a text node right after another text node (comments and hidden elements between do not count) 400 more, 150 if only whitespace; an anonymous block around a run of inline content (each run of text in a flex or grid container, each run of inline content between block-level or hidden children of a block container that has a block-level child) 3000; a text field (`input` of a text type, `textarea`) 2700 more; a list item (`li`, `summary`) 400 more; shown text byte 41; per byte of the longest block's text 48; per byte of the 48 longest unbreakable lines over 256 B 80; per distinct glyph (font, size, character) 2600, plus 96 KB once for any and 6 per shown text byte up to 256 KB (docs/js/budget-gap.md); CSS rule 790; decoded image pixel 4. Style sheets (2026-12-31): 210 a rule, 25 a selector, 170 a declaration, 24 more a custom property, 2 a byte, 185 a selector of cascade data (260 with an attribute selector), 2 KB a page sheet, and 2 a byte of an inline sheet's text (docs/js/budget-gap.md). Reserves: images 1 MB, stylesheets 2 MB. Text that scripts write is charged a bound on these text terms when it is written, until the next check counts it (docs/js/budget-gap.md, "Third pass").
- **Measured bytes (since 2026-12-08, ADR 0026; the reading rebuilt on the engine's own bytes by ADR 0030):** with the board's counting allocator (`Config::heap`), the page's real bytes are checked too, before and after each layout and before each script call. The estimate above still predicts what a layout adds; when the page's bytes pass the budget, the page is cut the same way (block boundary, note) or script writes are refused. See [Measured bytes](#measured-bytes-2026-12-08).
- **Text wins:** stylesheets and images that would pass the budget are dropped or get the grey placeholder.
- **Navigation:** the old document is freed when a navigation starts, so the old page does not overlap the new bytes.
- **Gate (CI run 46639853015, main 2e3646b, 2026-12-01, wasm32-wasip1, caps 12 MB engine / 18 MB total):** every page passes. Real and generated pages that are cut peak at 3.6 to 10.65 MB engine heap (highest `heap-cap-pseudo`, 10.65 MB), device total at most 14.28 MB; with the keyboard shown the heaviest page twice is 11.51 MB engine, 15.13 MB total. Full table: docs/m1/heap.md.
- Full mechanism, fit and open gaps: [Style, then cut](#style-then-cut-2026-11-30) and [Gaps of the styled cut](#gaps-of-the-styled-cut-2026-11-30). Re-fitting: [Re-fitting](#re-fitting).

## History: the first design and its refits (superseded)

Everything from here down to "Style, then cut" is the design as first built and refit on 2026-11-29. Its weights, reserves and `page_heap` of 8.5 MB are superseded by the section above. It is kept as measured then: the fork patch (section 1) is still how the parse stops, but the ledger, the page budget and the tables in sections 2 to 4 and "Engine wiring" are history. "Style, then cut" and "Gaps of the styled cut" are the current mechanism in detail.

Date: 2026-11-29 (history from here). Design and prototype; implemented on main as described in "Owner decisions" below. This design fixes roadmap `eng-defect-nodes-over-heap-abort`: pages between about 8 k text-heavy nodes and the 20 k limit run out of heap and abort.

**Superseded in part the same day:** the weights, reserves and `page_heap` below were refit, and the navigation overhead was found and removed. See [Refit and navigation](#refit-and-navigation-2026-11-29). The sections before it are kept as measured then.

**Superseded again on 2026-11-30:** the parse no longer sets the cut. The page is styled first and cut where its layout would pass the budget, with what is `display: none` and what makes a box counted. See [Style, then cut](#style-then-cut-2026-11-30).

- **Fork:** lhns/blitz `embedded-browser-patches`, `blitz-html` only. Commits:
  - `66e994ed`: chunked parse with a stop callback;
  - `e3e93985`: CSS rules and stylesheet links in the progress counts;
  - `d72c2be9`: chunks bounded to 8 KB;
  - `68375c3e` and `6744bcbb`: count long layout text;
  - `204f8fc4`: fix a text-merge regression from `6744bcbb`.

  Tip `204f8fc4`.
- **Prototype wiring:** branch `truncate-prototype-main`, on main `ba8b77d`. It is not for main as is.
- **Measurements:** wasm32-wasip1, against main `ba8b77d`, in MiB written as MB.
- **Gate numbers:** "engine heap" is `heap-cap-page`'s `engine_peak`, as gated since PR #20.
  - It is the live heap without the strip cache, through the core API: load, settle, first screen, then scrolling until the cache is full.
  - Caps: 12 MB engine heap, 18 MB device total (engine plus strips).
  - All runs below are under those real caps unless marked uncapped.

## Recommendation

- **Mechanism: parse in chunks and stop.** The Blitz fork has `HtmlDocument::from_html_until`. On a stop, html5ever finishes as if the document ended there. The tree stays valid, and the `<style>` and `<link>` already parsed stay. The engine appends a "Page cut short" note at the end of the body.
- **Trigger: a deterministic heap ledger in the engine,** not a free-heap callback. It charges an upper-bound estimate of the engine heap, from things the engine can count:
  - while parsing:
    - 720 B per node;
    - 42 B per byte of text, plus 120 B per byte past the first 16 KB of a single text node;
    - 1.3 KB per inline CSS rule;
  - when a linked stylesheet arrives: 1.3 KB per rule;
  - when an image arrives: 4 B per decoded pixel (from the header, before decoding).
- **When it stops:** the parse stops when the ledger plus a reserve reaches the page budget. The reserve is 1.75 MB for linked CSS (only if a `<link rel=stylesheet>` was seen) plus 1 MB for images. Stylesheets and images that would pass the budget are dropped or get the grey placeholder, as the per-resource caps do today.
- **Stop mark: page budget 8.5 MB** for the 12 MB engine heap.
  - The weights include a fixed 2.4 MB (UA sheet, Stylo globals, raster scratch; not the strips), so a page is predicted at no more than 10.9 MB.
  - **Single page loads:** measured at most 10.53 MB (Einstein) over 18 pages, 1.47 MB under the cap.
  - **Navigation is the binding case:** loading Einstein after ESP32 peaks at 11.63 MB, 0.37 MB under the cap. A budget of 9.0 MB reaches 11.98 MB there, so 9.0 is too high.
- **Effect on the defect:** generated text pages of 16-27 k nodes no longer abort. They show their first 6.5 k nodes at 6.86 MB.
- **Einstein:** 373 of 1818 KB of HTML, 6.1 k of 28 k nodes, the lead and 8 of 40 sections, at 10.53 MB.
- **ESP32:** its whole article, cut inside the reference list, at 9.90 MB (11.50 today).
- **Pages that fit today** are unchanged, except that Home automation loses 0.33 MB of its images.
- **Post-parse multiplier: "2-3x the parse" holds only for Wikipedia-shaped pages** (2.2-3.0x, engine heap over parse heap, images included).
  - It is 4.5x for a text-heavy page and 3-8x for small pages, where a fixed 1-2 MB dominates.
  - A single huge text block is about 30x.
  - At stop time the parse holds 10-45 % of the final peak, so a ratio cannot place the stop; per-unit weights can.

## 1. The fork patch

`packages/blitz-html` only, about 250 lines with tests. html5ever is unchanged.

- **`DocumentHtmlParser::parse_into_mutator_until(mutr, html, stop) -> bool`** replaces the one-shot `read_from`.
  - It feeds html5ever's `Parser` (a `TendrilSink`) in chunks of 4-8 KB, cut just before a `<` byte when there is one within the next 4 KB, else at a char boundary.
  - It calls `stop(&ParseProgress)` after each chunk, including the last. On `true` it drops the rest and calls `finish()`.
  - `parse_into_mutator` is now `parse_into_mutator_until(.., |_| false)`, so every parse runs this code.
  - Main's `read_from` also feeds html5ever in 4 KB pieces, at arbitrary bytes; html5ever accepts any split.
  - On the prototype branch, with the tip `204f8fc4` pinned, the host suite passes unchanged (49 + 4 tests, goldens included).
- **What `finish()` does mid-document:** html5ever's EOF handling closes every open element (tables, lists, inline formatting). Nodes are attached as they are created, so the tree is valid wherever the parse stops.
  - `<style>` elements are processed when the `DocumentMutator` flushes, after the parse, so every sheet already seen applies.
  - `<link>` requests are queued as each element is added, so sheets seen before the stop still load.
- **Tests:**
  - Stop at 1000 nodes inside `table > ul` with multi-byte text: the head sheet applies, no node is detached.
  - 750 KB of `<pre>` text without a `<`: the stop is still checked every 8 KB.
  - 85 KB of CSS across chunks stays one text node, unchanged.
- **`ParseProgress`:**
  - input bytes;
  - nodes: elements, text and comments;
  - text bytes outside `<style>` and `<script>`, and the part of them past 16 KB in one text node (`long_text_bytes`);
  - inline CSS bytes and rules (`{` count);
  - `<link rel=stylesheet>` count.

  They are counted in the `TreeSink` calls: a few adds per node.
- **Limits:**
  - The stop overshoots by up to one chunk: about 100 nodes on Wikipedia (45 B of HTML per node).
  - A stop can fall inside a `<style>`, which is then cut too, or inside a comment or script.
  - XHTML (xml5ever) is parsed whole.
- **`HtmlDocument::from_html_until(html, config, stop) -> (HtmlDocument, bool)`** wraps it.

## 2. Trigger

| option | sees at stop time | deterministic | verdict |
|---|---|---|---|
| node or byte budget | a count | yes | too blunt: bigpage is 2.5 k nodes and 10.1 MB, textpage 5.8 k and 9.3 MB, Einstein 7.5 k (no images) 11.1 MB, and one 128 KB `<pre>` 16.4 MB |
| free-heap callback in `Config` | the DOM so far | no | at stop time the heap holds 10-45 % of the final peak (textpage 22 %, ESP32 34 %). Linked CSS and images are not allocated yet: `QueueNet` delivers them on later ticks. The rest depends on page shape. Host tests would need a fake counter that drifts from the device. |
| **ledger of estimated bytes** (recommended) | nodes, text, long text, CSS rules, decoded pixels | yes | one model for the stop, late CSS and images; the same numbers on host and device |
| both | | partly | the callback adds nothing the ledger lacks |

- **Board differences:** if a board's free heap at navigation is below the configured budget, it can pass that number once, as the page budget (`min(page_heap, free - 2.4 MB - margin)`). A callback during the parse is not needed.

### The cost model, an upper bound

- **Data:** 19 page variants for the fit: the corpus, HN, Home automation, ESP32 with and without images, Einstein prefixes of 2.5-20 k nodes without images, and two generated pages of 16 k and 20 k nodes.
- **A least-squares fit is not enough.** Engine heap minus images = 1.05 MB + 829 B/node + 20 B/text byte + 2.0 KB/rule, with residuals of -2.0 to +2.2 MB.
  - Adding a "block" count (`p`, `li`, `td`, ... start tags) does not narrow that.
  - Page shape (hidden menus, reference lists, uniform paragraphs) is what moves it.
- **Upper bound instead:** the smallest linear model that is at or above every measured page (a linear program):

  > engine heap ≤ 2.36 MB + 719 B/node + 42 B/text byte + 1266 B/CSS rule + 4 B/decoded image pixel

  - Real pages: it over-predicts by 0-1.5 MB (Wikipedia about 1 MB).
  - Generated pages: it over-predicts by 4.5-5.5 MB, because uniform paragraphs are cheaper per node than Wikipedia's markup. They are cut earlier than needed, which is safe.
- **Long text:** one block of text costs far more per byte.
  - A single `<pre>` measures (uncapped) 16 KB 2.56 MB, 32 KB 4.54 MB, 64 KB 8.50 MB, 128 KB 16.42 MB: about 124 B per byte, plus its scrolled paint.
  - Painting does not cull inside a block, and Parley's line data grows with it.
  - Hence the 120 B per byte past 16 KB of one text node. Without that term, a 1.5 MB log page cut at 186 KB of text aborts.
- **CSS is per rule, not per byte:** Wikipedia's sheet is 180 B per rule and bigpage's 80 B, at a similar heap per rule.
- **Images** cost 8 B per pixel (2026-12-01; first fitted at 4): Blitz's RGBA8 copy plus the premultiplied copy vello_cpu keeps of the images a band draws (docs/m1/streaming-and-images.md).
- **Ledger weights:** the bound rounded (2.4 MB fixed, 720, 42, 1300 B), plus the long-text term.

## 3. What style, layout and the first render add

- **Parse live:** the `measure trunc` parse phase (prototype). It includes linked CSS (served synchronously) and excludes images. Style, layout and one screen follow.
- **Engine heap:** main's gate number, uncapped here.

| page | nodes | text KB | parse live MB | images MB | style + layout MB | engine heap MB | engine ÷ parse |
|---|---|---|---|---|---|---|---|
| dashboard | 299 | 1 | 0.30 | 0 | 0.38 | 1.29 | 4.3 |
| article | 607 | 31 | 0.41 | 0.20 | 1.71 | 3.19 | 7.8 |
| links | 848 | 4 | 0.44 | 0 | 0.73 | 1.72 | 3.9 |
| hn-front | 1216 | 4 | 0.75 | 0 | 0.85 | 2.24 | 3.0 |
| bigpage | 2548 | 29 | 4.35 | 1.72 | 2.90 | 10.10 | 2.3 |
| textpage | 5846 | 70 | 2.05 | 0 | 6.41 | 9.26 | 4.5 |
| wiki home automation | 6125 | 28 | 3.65 | 1.82 | 3.59 | 10.29 | 2.8 |
| wiki ESP32 | 7668 | 37 | 3.86 | 1.83 | 4.57 | 11.50 | 3.0 |
| Einstein 2.5 k (no img) | 2530 | 9 | 2.20 | 0 | 1.92 | 4.75 | 2.2 |
| Einstein 5 k (no img) | 5097 | 25 | 3.51 | 0 | 3.63 | 8.63 | 2.5 |
| Einstein 7.5 k (no img) | 7648 | 60 | 4.25 | 0 | 5.34 | 11.07 | 2.6 |
| Einstein 10 k (no img) | 10193 | 92 | 5.98 | 0 | 7.08 | 14.79 | 2.5 |
| Einstein 20 k (no img) | 20281 | 158 | 11.12 | 0 | 11.21 | 24.57 | 2.2 |
| generated 16 k | 16006 | 181 | 3.89 | 0 | | 15.30 | 3.9 |
| generated 20 k | 20002 | 227 | 6.41 | 0 | | 20.93 | 3.3 |
| one `<pre>`, 186 KB of text | 10 | 182 | 0.46 | 0 | 15.35 | 26.05 (`trunc` peak, one screen) | 57 |

- **Post-parse add, images excluded:** 1.7 MB + 490 B/node + 17 B/text byte, ±0.9 MB (textpage +1.6), for pages without huge text blocks.
  - The fixed part is raster scratch and the first style pass. (Since ADR 0030 the paint's scratch beyond the renderer's band buffers is charged inside `page_heap`: amendment 2026-12-28.)
  - The per-node and per-text parts are Taffy and Parley. Parley is the text term: textpage adds 6.4 MB of layout on a 2 MB parse.
- **Images:** Einstein's first 7.5 k nodes bring 7.3 MB of decoded images, more than everything else on the page. Hence their own charge.
- **Check:** the ESP32 and Home automation rows equal heap.md's PR #20 results (11.50 and 10.29 MB).
- **The defect's pages:** heap.md's nodes12k and nodes15k were not committed, and their generator is not on main.
  - The generated pages here (paragraphs with bold, italic and a link) are about 30 % lighter per node: 0.96 KB against 1.32 KB.
  - A heavier variant with 3x the text per paragraph (24 k nodes, 27.8 MB uncapped) is among the held-out pages below.

## 4. Truncated pages under the ledger

`heap-cap-page` under the 12 MB and 18 MB caps, prototype branch at fork `204f8fc4`, page budget 8.5 MB (9.0 for comparison).

| page | engine MB at 8.5 | shown at 8.5 | engine MB at 9.0 | main today |
|---|---|---|---|---|
| corpus (dashboard, article, links, bigpage, textpage), HN | 1.29-10.10, unchanged | whole | unchanged | same |
| wiki home automation | 9.97 | whole, 1.5 of 1.8 MB images | 10.29 | 10.29 |
| wiki ESP32 | 9.90 | 261 of 342 KB, 6.5 k of 7.7 k nodes: the whole article, cut in the references | 10.24 | 11.50 |
| **Einstein** | **10.53** | 373 of 1818 KB (21 %), 6.1 k of 28 k nodes, 8 of 40 sections (through "Coming to terms with fame, 1921-1923"); about 1 MB of images, the rest grey | 10.94 | placeholder |
| Einstein, no images | 9.52 | 366 KB, 6.1 k nodes | 9.87 | placeholder |
| generated 16 k, 20 k, 27 k nodes | 6.86 | first 6.5 k nodes (96 KB) | 7.27 | **abort** (16 k, 20 k); placeholder (27 k) |
| *held out:* heavy paragraphs, 24 k nodes | 7.10 | 5.6 k nodes | 7.48 | placeholder (over 20 k nodes; 27.8 MB uncapped) |
| *held out:* textpage with 3x text | 9.09 | 3.9 k of 5.8 k nodes | 10.19 | abort (13.2 MB uncapped) |
| *held out:* Wikipedia "Python (programming language)" | 9.74 | 330 of 1007 KB, 6.4 k of 17 k nodes | 10.17 | abort (17 k nodes pass the node limit; 21.2 MB uncapped) |
| *held out:* Wikipedia "World War I" | 10.42 | 383 of 1705 KB, 6.1 k of 27 k nodes | 10.79 | placeholder |
| *held out:* 1.5 MB log in one `<pre>` | 8.45 | first 64 KB | 8.45 | abort |
| **navigation:** ESP32, then Einstein | **11.63** | as above | **11.98** | |
| navigation: bigpage, then Einstein | 11.59 | | 11.59 | |

- **Held out:** the five pages marked so were not used to set the weights. All fit at 8.5 MB. The largest is World War I at 10.42 MB.
- **Device total:** at most 15.26 MB (navigation), under 18.
- **Navigation is the tightest case.** Loading Einstein after a heavy page peaks 1.0-1.1 MB above loading it fresh (10.53 MB).
  - This is not the new document's body overlapping the old page. Bigpage followed by a 3 MB-budget Einstein peaks at only 4.17 MB, so the extra grows with the new page.
  - The cause is not isolated. It is consistent with leftovers of the old page (heap.md: about 0.35 MB) plus caches that grow on the second page.
  - At 9.0 MB it leaves 0.02 MB, which is why the recommendation is 8.5.
- **Yes, a truncated Einstein fits the 12 MB engine heap:** 10.53 MB fresh, 11.63 MB after the worst navigation measured.
- **Einstein's share is set by its own nodes and text.** Without images it shows almost the same part, because the 1 MB image reserve is held either way.

## 5. Later: incremental layout and restyle

- **Late CSS:**
  - A sheet that arrives after the first layout, or `<style>` in the body, forces a full restyle and relayout. Measured as a `font-size` change on `body` after the first render, on top of the settled heap: 0.19 MB at 6 k nodes, 0.30 MB at 7.5 k, 1.1 MB at 20 k.
  - That is less than the first screen and scrolling add, so on a page cut at the stop it does not set the peak.
  - Inline `<style>` in the body is charged as it is parsed. Linked sheets are charged when they arrive: first against the reserve, and dropped if they would pass the budget.
- **Images arriving later** are charged one by one. The ledger also bounds their total, which the per-image caps do not: `image_pixels` allows 1 MP (4 MB) per image.
- **Progressive parsing** (showing the start of a page while the rest downloads) fits the same API: the callback already runs per chunk, and the ledger only grows. A free-heap callback would be harder there, since layout of the visible part would mix with the parse.
- **Changing weights:**
  - Fork levers that cut Parley or Taffy (heap.md levers 7 to 9) lower the per-node and per-text weights, and the bound would need a re-fit with `measure trunc` and the prototype's `heap-cap-page --cost-mb`.
  - Culling paint inside a text block would lower the long-text weight.
  - The heap-cap cases proposed below catch a bound that has become too low.
- **Not proposed: tail trimming.** Instead of dropping a stylesheet over budget, a later version could trim DOM nodes from the end before the first layout. Layout waits for critical stylesheets, so their cost is known by then. Only worth it if dropped sheets show up in practice. On the measured pages, the CSS always fit the reserve (Wikipedia: about 1.5 MB).

## Engine wiring (follow-up for main, about 70 lines)

As on the prototype branch:

- **`Limits`:**
  - Add `page_heap: usize`, defaulting to 8.5 MB on the P4. Document it as the 12 MB engine heap, minus the ledger's fixed 2.4 MB, minus about 1.1 MB for navigation and unmeasured shapes.
  - `dom_nodes` stays as the backstop, but as a stop: the parse never creates more than `dom_nodes` nodes (owner question 1). At 720 B per node, the ledger stops well before 20 k on the P4.
- **`open_document`:**
  - Drop the `estimate_nodes` rejection, which would show the placeholder for Einstein, or keep it only for estimates far above `dom_nodes`.
  - Call `HtmlDocument::from_html_until` with `|p| cost(p) + reserve(p) >= page_heap || p.nodes >= dom_nodes`, where:
    - `cost(p) = 720 * nodes + 42 * text_bytes + 120 * long_text_bytes + 1300 * style_rules`;
    - `reserve(p) = (if p.stylesheet_links > 0 { 1.75 MB } else { 0 }) + 1 MB`.
  - Keep the last `cost(p)` as the ledger, and the CSS reserve as `css_reserve`.
  - If the parse stopped, append the note: a `<p>` with `clear: both` at the end of `<body>`, built with the `DocumentMutator`. "Page cut short: it is too large for this device. Showing the first N KB of M KB."
- **`deliver`:**
  - **Stylesheet:** costs 1300 B per `{`. Over `page_heap - ledger`, drop it, like an oversized sheet today. Otherwise add it to the ledger and take it off `css_reserve`.
  - **Image:** costs 8 B per pixel from `image_pixels()` (`cost::IMAGE_PIXEL`). Over `page_heap - ledger - css_reserve`, use the placeholder. Otherwise add it to the ledger.
- **Tests (host, deterministic):**
  - A generated page over a small `page_heap` shows its first part and the note (golden).
  - A page under the budget is unchanged.
  - Images past the budget get the placeholder.
  - The two tests that set `dom_nodes = 50` and expect the placeholder change if question 1 is accepted.
- **Gate:** add heap-cap cases for a committed generator's 15-20 k node text page and a long `<pre>`, plus a `--next` navigation onto the truncated page. All must pass under 12 MB.
- **Fork pin:** bump `[patch.crates-io]` to `204f8fc4` (ADR 0009 amendment: the chunked parse).

## Owner decisions (2026-11-29)

The coordinator answered the open questions of the design; the implementation follows them.

1. **Node limit:** stays 20 000, as a stop. The pre-parse `estimate_nodes` rejection is gone (and its test); the parse stops at `Limits::dom_nodes` nodes at the latest. On the P4 the ledger stops far earlier.
2. **Budget:** `Limits::page_heap` is 8.5 MB. 9.0 MB came within 0.02 MB of the cap after a navigation.
3. **Note:** "Page cut short — showing the first N KB of M KB." at the end of the shown content only.
4. **Text wins:** later stylesheets over the ledger are dropped and later images get the grey placeholder, as the per-resource caps do.
5. **Navigation overhead:** the 1 MB extra after a navigation is not investigated now; roadmap `eng-nav-heap-overhead`.

## Implementation notes

- `Engine::open_document` stops the parse with the ledger (`parse_cost` plus the reserves) and `dom_nodes`; `deliver` charges stylesheets (1300 B per `{`) and images (4 B per decoded pixel). The prototype's separate `image_pixels_total` and `css_bytes_total` limits are not kept: the ledger bounds both.
- The heap-cap gate generates three pages under `target/` (`tools/measure/src/heap_cap.rs`): `heap-cap-truncated` (2000 heavy paragraphs, about 18 k nodes), `heap-cap-pre` (a 1.5 MB `<pre>`), and the 50 k-node `heap-cap-oversized`. A last row navigates from the heaviest page to the truncated one. Results: docs/m1/heap.md.

## Measured on main (2026-11-29)

The wiring on main gives the design's numbers: Einstein 10.53 MB, ESP32 9.90 MB, Home automation 9.97 MB, heap-cap-truncated 6.73 MB, heap-cap-pre 8.53 MB (table in docs/m1/heap.md).

- **The bound fails on one shape.** `heap-cap-oversized` (`<p>paragraph n</p>`, two nodes per block) measures 10.99 MB against a predicted 9.9 MB (7.5 MB ledger plus 2.4 MB fixed). It stays under 12 MB only because it has no images or linked sheets to use the reserve. Per node it costs about 870 B, not 720 B. Not retuned here: raising `NODE_COST` or lowering `page_heap` changes what Einstein and ESP32 show, which is the owner's trade-off. Roadmap `eng-defect-ledger-light-blocks`.
- **Navigation leftover after a long block.** Scrolling a long `<pre>` page left about 2.7 MB in the renderer (scene and raster scratch kept for the largest page painted); loading the next page peaked at 13.8 MB and aborted. `parse_until` now drops the renderer with the old document, and the device totals of the whole corpus fell by 0.4 to 1.3 MB. The rest of the navigation overhead is still open (`eng-nav-heap-overhead`).

## Refit and navigation (2026-11-29)

Roadmap `eng-nav-heap-overhead` and `eng-defect-ledger-light-blocks`. Fork pin `6ab4e72b` (ADR 0009 amendment). wasm32-wasip1, MiB written as MB.

### The navigation extra was the new document's bytes

- **Cause:** the old page stayed alive until the new document was parsed. The new document's bytes arrive before that: `Net` buffers the whole body (on the device, while it downloads). So a navigation peaked at the old page's live heap plus the new HTML.
- **Measured** with `measure heap-nav <first> <second>`. The first page allocates in one phase and the second in another, so the peak splits into the old page's bytes and the new page's.
  - ESP32 then Einstein: 11.63 MB, of which 9.86 MB is ESP32 and 1.78 MB is new. Einstein's HTML is 1 862 175 B, which is 1.78 MB.
  - Dashboard then Einstein: 10.53 MB, the same as Einstein fresh.
  - Einstein then Einstein: 12.25 MB. That is over the 12 MB cap, so on main a reload of Einstein would abort. The gate missed it: its navigation targets had at most 0.9 MB of HTML.
  - The extra grew with the new page because it is the new page's HTML, not caches. Leftovers after the old page is gone are 0.38 MB, the same after any first page:
    - 0.19 MB of band scratch kept by the engine (`rgba`, `px`);
    - 0.2 MB of process globals that survive dropping the browser (Stylo, fonts).
- **Fix:** `start_document` frees the old document and renderer when the navigation starts, not when the response arrives.
  - The panel keeps its last frame while loading. Input does nothing meanwhile.
  - A failed load already replaced the old page with a message, so nothing else changes.
  - The guard is the test `the_old_page_is_freed_while_the_next_one_loads`. The gate's navigation row would still pass without the fix (about 11.6 MB).
- **After the fix:** ESP32 then Einstein peaks at 10.42 MB (Einstein fresh: 10.53). A navigation's peak is now the larger of the old page's live heap and the new page's own peak.

### Refit of the ledger

- **The old bound failed often, not once.** 2.4 MB + 720 B/node + 42 B/text byte + 1300 B/rule is under 36 of the 130 measured pages.
  - By up to 10.2 MB: 2000 form rows.
  - Also dense tables, `<p>x` runs and `<details>`.
  - `<p>n</p>` was one of them.
- **Fit set:** 130 pages, each measured whole with no stop (`heap-cap-page --page-heap-mb 1000`). The counts come from `measure parse-stats`. Pages over 20 k nodes were left out, since the node limit stops them.
  - The corpus.
  - 12 fetched pages (Wikipedia, MDN, the Rust book, the Bash manual): whole, and 25/50/100 % prefixes without images.
  - Generated shapes:
    - `p`, `li`, `div`, headings, nested `div`s;
    - links made blocks, table cells, flex items, inline blocks and grid items by CSS;
    - custom elements, `center`, `details`;
    - form rows, tables, dense `<td>x` tables, `<p>x` runs;
    - inline-heavy paragraphs;
    - paragraphs of 1, 4 and 12 KB of prose;
    - `<pre>` blocks of 8 and 15 KB, and one `<pre>` from 16 to 128 KB;
    - 2000-6000 inline CSS rules.
  - The generators and the linear program: `tools/measure/ledger_fit.py`.
- **New counter `boxes`:** elements that make a box of their own, which is every element except inline text markup and head content. It is counted in the fork's `ParseProgress`.
  - Nodes alone over-predict Wikipedia by 4-6 MB, because they must also cover pages of tiny blocks.
  - A list of block tags is not a bound: unknown and custom elements, `form` and `fieldset` would be charged as inline.
  - Inline elements given boxes by CSS are covered by the node weight, which those pages set.
  - Other counters tried (block tags, table cells, `style` attributes, text-bearing blocks, elements) did not lower Wikipedia's over-prediction by more than 0.3 MB.
  - Stripping `style` attributes from Berlin saves 1.15 MB, and the bound covers Berlin without a term for them.
- **Upper bound (linear program, all pages at or under it):**

  > engine heap ≤ 1.9 MB + 1137 B/node + 779 B/box + 40.8 B/text byte + 842 B/CSS rule + 131 B/text byte past 16 KB of one node + 4 B/decoded image pixel

  - The weights are rounded up to 2.0 MB, 1140, 780, 41, 845 and 132 B. All 130 pages are 0.11 MB or more under the rounded bound.
  - The tight pages: bigpage, form rows, grid items, the 15 KB `<pre>` blocks and the single `<pre>` sweep.
  - **Text in mid-sized blocks** costs about 40 B per byte: 1-12 KB paragraphs and 8-15 KB `<pre>`s.
    - The first refit had none of these pages. It charged 22 B per byte, and such pages aborted under the cap.
    - Wikipedia's text, split by links into short runs, is cheaper.
  - **Long text** costs 80-210 B more per byte, in steps as buffers double: a `<pre>` measures 8.53 MB at 64 KB and 11.70 MB at 72 KB.
- **Leave-one-out:** each page in turn is held out of the fit and checked against the bound fit on the rest.
  - The largest misses: the 4000-link grid 0.43 MB, bigpage 0.39 (2541 inline rules and data-URI images), a 69 KB `<pre>` 0.24, form rows 0.17.
  - Before the CSS-heavy pages were added, bigpage missed by 1.55 MB.
- **Real pages are over-predicted by 1.2-4 MB** (Wikipedia prefixes 2.5-4). Every bound tried kept that: dropping the blockified-inline or table shapes, or minimising the error on real pages only, saved under 0.6 MB.
  - Wikipedia is cheaper per unit than any generated page. It has hidden menus and small tables, and the parse cannot see `display:none`.
- **Stop overshoot:**
  - The stop was checked every 4-8 KB. Tag-dense markup (`<p>x<p>x`) makes a box every 4 bytes, about 1000 boxes past the budget per chunk. The fork now checks every 0.5-1 KB.
  - The engine also stops when another chunk like the last one would pass the budget, not after it has.
  - **Remaining risk:** one dense chunk after sparse markup can still overshoot. `<p>x` gives 128 boxes in 512 B, about 0.4 MB.
- **Reserves:**
  - Linked CSS: 1.25 MB (was 1.75). Wikipedia's 1191-1398 rules cost 0.96-1.13 MB at the new rule weight.
  - Images: 1 MB, unchanged.

### `page_heap`: 9 MB

- **Budget:** 12 MB engine heap = 2.0 MB fixed + 9 MB `page_heap` + 1 MB.
  - The 1 MB covers the largest leave-one-out miss (0.43 MB) and that overshoot (about 0.4 MB). That leaves about 0.2 MB if both hit one page.
- **Bound:** every page's bound is at most 11 MB, 1 MB under the cap. A page shaped like none of the 130 can come closer, by up to the misses above.
- **Gate** (`heap-cap`, 12 and 18 MB caps): 27 pages, plus a stress run of the tight shapes cut short.
  - The 7 `held-` pages were fetched after the fit and are not in it.
  - Highest engine heap: 10.10 MB, bigpage, which is shown whole. The navigation row (bigpage, then the 1.8 MB generated page) is the same 10.10 MB.
  - Stress run: highest 9.82 MB (15 KB `<pre>` blocks), then 9.74 (grid items).
  - Device totals: at most 13.66 MB (was 14.81).
  - Tables: docs/m1/heap.md.
- **What it costs:**
  - The old bound let Wikipedia use up to 10.5 MB.
  - The new one stops real articles at 8.4-9.9 MB, because it has to cover the heavier shapes.

| page | before (8.5 MB, old weights) | after (9 MB, refit) |
|---|---|---|
| Einstein | 373 of 1818 KB, 10.53 MB | 275 of 1818 KB, 9.34 MB |
| ESP32 | 261 of 342 KB (the whole article), 9.90 MB | 140 of 342 KB, 8.44 MB |
| Home automation | whole, 9.97 MB | 273 of 317 KB, 8.75 MB |
| textpage | whole, 9.26 MB | 73 of 100 KB, 7.33 MB |
| heap-cap-oversized (`<p>n</p>`) | 10.99 MB, over its bound | 46 of 526 KB, 7.50 MB |
| navigation onto Einstein after ESP32 | 11.63 MB | 10.42 MB (measured at 8.5 MB, before the refit) |

**Owner trade-off:** each 0.25 MB of `page_heap` shows 5-10 KB more Wikipedia HTML (ESP32 5, Einstein 10), and takes the same 0.25 MB from the 1 MB allowance.

**Re-fitting:** superseded; see [Style, then cut](#re-fitting).

## Style, then cut (2026-11-30)

Roadmap `eng-cut-after-style`. Owner decision of 2026-11-30: keep the safe cut, but make the estimate smarter so that long articles show more. The ledger of PR #27 was an upper bound from parser counts alone. It over-predicted Wikipedia by 2.5-4 MB, because generated shapes cost more per unit and the parse cannot see `display: none`. No fork change (pin `6ab4e72b`). wasm32-wasip1, MiB written as MB.

### Mechanism

The cut moves from the parse to the styled tree. Both steps count things, never the allocator, so they are deterministic.

1. **Parse:** it stops at the first of these:
   - a bound on the parsed and styled tree reaches `page_heap`. The bound is 770 B per node, 2 B per text byte and 790 B per inline CSS rule, plus the larger of the document's bytes and the stylesheet reserve. The two are not added because the bytes are freed before the sheets arrive and the tree is styled.
   - the read-ahead limit, the previous ledger (1140 B per node, 780 per box, 41 per text byte) at 4/5, does (see [The node slab](#the-node-slab));
   - `dom_nodes` is reached.
2. **Style and cut:** at the first resolve, once the linked stylesheets are in (and, since [Gaps](#gaps-of-the-styled-cut-2026-11-30), the other subresources or 2 s), Stylo styles the parsed tree (`resolve_stylist`) before any layout.
   - `src/cost/estimate.rs` walks the tree in document order and cuts where the styled bound reaches the budget.
   - The budget is `page_heap` minus the CSS rules, the image reserve and the node slots the cut empties.
   - The rest of the tree is dropped, the note is appended, and layout runs once.
3. **Every later resolve** checks the styled tree against the budget again. A late stylesheet, `:hover` or an attribute change can show what was hidden, and that is cut too (test `content_shown_after_the_cut_is_charged`).

**Styled bound:** 2.0 MB fixed, which is outside `page_heap`, plus:

| unit | bytes |
|---|---|
| node that makes nothing: at or below `display: none`, head content, comments | 380 |
| shown inline element (`span`, `a`, `display: contents`) | 1610 |
| shown box: block-level, table part, atomic inline | 2910 |
| `::before` or `::after` | 980 |
| text node of only whitespace | 280 |
| shown text byte | 41 |
| per byte of the longest block's text, in all its text nodes | 48 |
| per byte of the 48 longest lines over 256 B with no break opportunity | 80 |
| per shown text byte, up to 256 KB (glyphs on screen) | 6 |
| per distinct glyph (font, size, character) in shown text; 96 KB once for any (past a font's first 16 KB of ASCII, all 94 printable count) | 2600 |
| CSS rule, inline or linked | 790 |
| decoded image pixel | 4 |

**Details:**

- **Block boundaries:**
  - The block that holds the first node over the budget goes with it, so the page ends after a whole paragraph, list item or cell.
  - A block is kept in part only if what comes before it is under half the budget, as with one long `<pre>`. Its text is then cut at a line or word break.
  - A page whose parse stopped but which fits drops the block the parse stopped in.
  - Test: `the_cut_ends_on_a_block_boundary`.
- **Head and body:** only body content is cut. With a budget smaller than the head, the body is emptied (test `a_budget_smaller_than_the_head_keeps_the_head`).
- **Images:**
  - Images that arrive before the cut are held, with their encoded bytes charged (`held_waiting`, off every room), until the page is cut once and every request is answered, or 2 s.
  - The batch is then planned together (`plan_batch`), so the first images share the room fairly instead of the first taking it all.
  - With every subresource in, the cut holds back only what the held images decode to, up to the 1 MB image reserve: the sum of their rasters plus the largest peak's excess (`held_reserve`), and no stylesheet reserve.
  - Text still wins: past the budget, images get the grey placeholder as before.
- **Long text:** layout keeps scratch sized to the longest block it laid out.
  - Earlier builds' buffers doubled in steps: charged linearly per byte, a 68 KB `<pre>` cut to fit 9 MB peaked at 11.94 MB, just past the 64 KB step. That term (87 B a byte past 16 KB, rounded up to a power of two) was charged per text node, then per block.
  - On wasm32 today one block holds 84 B a byte at any length from 1 KB to 256 KB, without steps, and the same bytes in many blocks 38: the term is now 48 B per byte of the longest block (docs/js/budget-gap.md).

### The node slab

- **Cost:** Blitz keeps nodes in a slab, and the slots of the nodes a cut drops stay allocated: 136 B each on wasm32.
- **Measured:** Einstein without images was parsed as far as the style bound allows and cut at 346 KB. It peaked at 11.06 MB. The same 346 KB loaded as a page of its own peaked at 9.66 MB. The difference, 1.4 MB, is about 10 k emptied slots.
- **Hence two changes:**
  - the cut charges the slots it empties, at `size_of::<Node>()` plus the slot's version;
  - the parse stops at the read-ahead limit. Real pages cost less per unit than the previous ledger, which covers every shape, so the cut almost always falls before that limit.
- **Trade-off:** content hidden by CSS gets about 25 % of extra parse room. With the read-ahead at twice the previous ledger instead:
  - a page of 1000 hidden rows before its text (`gen-hidden-1000`) shows 310 KB instead of 194;
  - Einstein shows 278 KB instead of 291, and Paris and Tokyo lose 11-13 KB.

### Fit

- **Data:** 129 pages, each measured whole with no cut and fitted with `tools/measure/ledger_fit.py fit`. Each page has a `heap-cap-page --page-heap-mb 1000 --cap-mb 200 --total-cap-mb 220` run and a `measure parse-stats` run. The pages:
  - the corpus;
  - 12 fetched pages, whole and as 25/50/100 % prefixes without images;
  - the generated shapes of PR #27;
  - new generated shapes: hidden subtrees with attributes, `::before`/`::after`, numbered lists and CSS tables (`ledger_fit.py gen`).
- **Linear program:**
  - Every page is at or under the bound.
  - Over-prediction is minimised on pages of 5-13 MB, where pages are cut.
  - The fixed part is held at 2.0 MB. Left free, it came out at 1.9-2.0 MB.
  - The style-phase bound is fitted with every page weighted alike and the rule weight held at the layout bound's 790 B. Weighted like the layout bound, it put 78 B on each text byte, and text pages were cut by the parse at half their room (`stress-p-4k` 92 KB instead of 220). Left free, the rule weight took 4.3 KB.
- **Over-prediction of real pages,** measured whole with images off. The last column is a bound refit on the same pages from parser counts alone, the form of the previous ledger.

| page | measured MB | styled bound | parser-count bound |
|---|---|---|---|
| ESP32 | 9.69 | +2.03 | +6.29 |
| ESP32, first 50 % | 8.26 | +1.22 | +4.59 |
| Home automation | 8.49 | +1.35 | +4.15 |
| Python, first 50 % | 12.29 | +1.66 | +5.22 |
| Rust, first 50 % | 13.00 | +2.77 | +6.88 |
| MDN Array | 6.92 | +1.69 | +6.62 |
| textpage | 9.27 | +2.97 | +7.59 |

- **Main's committed weights** over-predict Wikipedia by 2.5-4 MB (see [Refit](#refit-of-the-ledger)), but they were fitted without the new shapes and are under some of them (below).
- **Held out:** the seven `held-` pages were fetched after the fit. All are under the bound, by 1.3-1.9 MB.
- **Leave-one-out:** the largest misses are for shapes no other page in the fit resembles:
  - `::before`/`::after` rows: 1.52 MB;
  - inline custom elements in one text layout: 1.52 MB;
  - a dense `<td>x` table: 1.14 MB;
  - hidden rows: 0.66 MB;
  - Berlin's first 25 %: 0.32 MB.
- **Tried, not kept:**
  - Counters from the laid-out page (text layouts, their text, lines) fit no tighter on Wikipedia (ESP32 +3.49 MB), and they exist only after layout.
  - Table cells and `style` attributes as their own terms gained 0.25 MB.
  - Boxes with text of their own, list items and text nodes with text got weight 0: boxes, inline elements and text bytes cover them.
- **Found on main:** its ledger is 3.4 MB under a page of `::before`/`::after` rows. `gen-pseudo-2000` measures 11.85 MB against a bound of 8.43 MB. The 6000-row `heap-cap-pseudo` aborts on main with an allocation failure. Here it is cut at 24 KB and peaks at 10.64 MB.

### `page_heap`: still 9 MB

- **Budget:** 12 MB = 2.0 fixed + 9 `page_heap` + 1.
- **The 1 MB margin:**
  - The cut is exact, so the parse overshoot of up to 0.4 MB, which the margin also covered, is gone.
  - The leave-one-out misses above are for shapes in the fit set, so they are covered. A new shape like them could still come 1-1.5 MB over.
  - Raising `page_heap` would spend that margin.
- **Gate:** `heap-cap` under the 12 and 18 MB caps; results in docs/m1/heap.md.
  - Real pages that are cut peak at 6.5-10.7 MB, generated ones at 8.3-10.6 MB.
  - Device totals are at most 14.28 MB.

### Shown, before and after

- **Before:** main at `67049bf`, from the 2026-11-29 gate in docs/m1/heap.md.
- **After:** this change.
- **Engine heap:** the gate's number. The margin to 12 MB is in brackets.
- **Scale:** ESP32 and Einstein are still below what PR #24's first ledger showed (261 and 373 KB). That ledger was under 36 of the 130 fit pages.

| page | before: shown KB, engine MB | after: shown KB, engine MB (margin) |
|---|---|---|
| ESP32 | 140 of 342, 8.44 | 185, 9.43 (2.57) |
| Einstein | 275 of 1818, 9.34 | 291, 9.67 (2.33) |
| Home automation | 273 of 317, 8.75 | all, 9.59 (2.41) |
| textpage | 73 of 100, 7.33 | 87, 8.32 (3.68) |
| Python | 259 of 983, 8.47 | 289, 9.27 (2.73) |
| World War I | 277 of 1665, 9.16 | 299, 9.49 (2.51) |
| Rust | 220 of 1051, 7.89 | 266, 9.99 (2.01) |
| Berlin | 260 of 1688, 9.82 | 262, 10.15 (1.85) |
| List of sovereign states | 332 of 1116, 8.96 | 353, 10.68 (1.32) |
| MDN Array | 152 of 239, 5.52 | all, 6.92 (5.08) |
| Bash manual | 95 of 1016, 5.65 | 116, 6.47 (5.53) |
| held: Linux | 264 of 961, 9.02 | 284, 9.58 (2.42) |
| held: Paris | 263 of 1831, 9.71 | 268, 9.93 (2.07) |
| held: Photosynthesis | 240 of 950, 8.87 | 284, 9.69 (2.31) |
| held: Tokyo | 267 of 1880, 9.94 | 271, 10.18 (1.82) |
| held: Python classes | 96 of 105, 5.55 | all, 5.86 (6.14) |
| heap-cap-truncated | 120 of 1712, 6.06 | 167, 8.43 (3.57) |
| heap-cap-pre | 59 of 1355, 8.12 | 63, 8.80 (3.20) |
| heap-cap-oversized | 46 of 526, 7.50 | 53, 8.26 (3.74) |
| heap-cap-pseudo | abort | 24 of 86, 10.64 (1.36) |

### Time

- **Measured:** wasm under Node on the host, the engine's load from `Browser::load` until it settles (`heap-cap-page`'s `load_ms`).
- **Cut pages:** World War I loads in 0.96 s:
  - parse 227 ms;
  - style of the whole parsed tree 200 ms;
  - the cut's walks and the trim 85 ms;
  - restyle and layout of what is kept 307 ms.

  Einstein: 165, 197, 103 and 247 ms of 0.85 s. ESP32: 157, 139, 79 and 350 ms of 0.83 s.
- **The extra over main** is styling the part that is dropped, plus the walks: about 150-250 ms, 20-30 % of a cut page's load.
- **Pages that are not cut:** hn-front spends 5 ms in the walk. The style pass is not extra, because layout reuses it.
- **Wall time of a whole `heap-cap-page` run,** load, scroll and render, best of 3:

| page | main | this change |
|---|---|---|
| ESP32 | 1.44 s | 1.70 s |
| Einstein | 1.57 s | 2.07 s |
| Home automation | 1.46 s | 1.71 s |
| textpage | 1.18 s | 1.52 s |
| World War I | 1.68 s | 2.58 s |
| bigpage | 1.33 s | 1.39 s |
| hn-front | 1.03 s | 1.18 s |

  The ratios include the extra content each page now shows.

### Evaluated, not built

**Emergency reserve (ballast): measured, not built.**

- **The idea:** the board's allocator wrapper keeps a 1 MB block. On a failed allocation it frees the block, retries and raises a flag, and the engine stops and drops caches when it sees the flag. This turns an out-of-memory abort into a soft stop.
- **Measured** as `page_heap` 10 MB under a 13 MB cap, that is 12 MB plus the ballast:
  - every page of the gate and the stress set passes;
  - the highest peak is 11.94 MB (held: Tokyo): even the 12 MB cap was not passed, but only by 0.06 MB;
  - ESP32 shows 275 KB instead of 185, Einstein 343 instead of 291, World War I 351 instead of 299, textpage 97 instead of 87 (`b10` run).
- **Why not built:**
  - It is the same as raising `page_heap` by 1 MB and keeping 1 MB of the device's heap aside.
  - The peak comes during layout and raster, where the engine cannot react to a flag. The net only survives the one failed allocation that frees the block; a second one aborts.
  - Whether the net trips on the device depends on PSRAM fragmentation, so the cut would no longer be reproducible.
  - The wrapper belongs in the board crates.
- **Owner trade-off:** raise `page_heap` to 10 MB, with or without the net. On the pages measured, each MB shows 50-90 KB more of an article.

**Lay out only near the screen: estimated, not built.**

- **The idea:** keep each block's measured height, and build Parley layouts only for blocks near the viewport and the strip margin.
- **Gain:**
  - Parley holds 22 % of ESP32's retained heap after the fork levers (2.26 of 10.32 MB, docs/m1/heap.md) and 48 % of textpage's.
  - At the cut that is about 1.6 MB on ESP32. By the `b10` rate (50-90 KB per MB) that is 80-140 KB more: about the whole ESP32 article, and Einstein to about 370 KB.
  - The styled bound's text and box weights would need a refit with lazy layouts.
- **Size:** a Blitz-fork patch, estimated at 600-1200 lines.
  - Inline layout keeps a measured size per block and drops the layout off screen.
  - Paint, hit testing, selection and text input rebuild it on demand.
  - Taffy's measure caching must accept a block whose layout is gone.
- **Risk:** high (heap.md lever 7). Proposed as a follow-up: roadmap `eng-lazy-text-layout`.

### Re-fitting

- Generate the shapes with `python tools/measure/ledger_fit.py gen <dir>`, and fetch real pages with `testpages/fetch.sh`.
- On each page, run (wasm) `heap-cap-page <page> --page-heap-mb 1000 --cap-mb 200 --total-cap-mb 220` and `measure parse-stats <page>`, and prefix the second line with `stats `.
- Run `ledger_fit.py fit <files>` for both bounds and the leave-one-out misses.
- Round up, put the weights in `src/cost/estimate.rs`, and re-check with `heap-cap`.

## Gaps of the styled cut (2026-11-30)

Roadmap `eng-cut-gaps`. Follow-up to [Style, then cut](#style-then-cut-2026-11-30). Host tests, release build.

### Subresources still in flight

- **The gap:** the first cut ran at the first resolve. Blitz holds that resolve only for stylesheets linked from the `<head>`. With an image or a body `<link>` still in flight, the cut held back the stylesheet reserve left over plus the whole 1 MB image reserve, and a cut is never undone.
- **Measured** with a net that answers chosen URLs some ticks late (`late_subresources_do_not_shrink_the_cut`). The page has 3000 paragraphs, a head and a body stylesheet, and a 300 x 300 image.

  | delivered late | shown before | shown now |
  |---|---|---|
  | nothing | 102 KB | 102 KB |
  | head stylesheet | 102 KB | 102 KB |
  | body stylesheet | 75 KB | 102 KB |
  | image | 75 KB | 102 KB |
  | all three | 75 KB | 102 KB |

  Without a head sheet, nothing held the first resolve. Even instant delivery was cut with the image request in flight (93 KB).
- **Fix:** a page that loses content to the cut waits for all its subresources before the first cut, up to `CUT_WAIT_MS`. That is 2 s after the first attempt, which comes once the head's stylesheets are in, so a slow head sheet does not use up the wait.
  - Meanwhile nothing is laid out or drawn, and the panel keeps its last frame, as while a head sheet loads.
  - Past the timeout it is cut with the reserves as before. A hung request then costs content, not memory (`the_cut_waits_for_subresources_up_to_a_timeout`).
  - Pages that fit are not held. `is_idle` is false while a page is held.
- **Open (owner):** the 2 s and where it starts. A longer wait shows more on a slow network but delays the first frame of every long page.

### Per-frame cost

- **Before:** every resolve walked the tree twice: once for the over-check and once for the ledger.
- **Measured** on a 20 k-node page (host release): a walk takes 0.7-2.1 ms, the mean of 100 in each of six runs. The machine was shared with other builds. Whole tap ticks took 4-25 ms, and the change in them is within that noise.
- **Now:**
  - the walk is skipped unless some restyle damage needs a relayout, or a delivery or invalidation set a full redraw. A display, `::before`/`::after`, text or tree change always needs a relayout.
  - Repaint-only damage, such as a `:hover` colour, walks nothing. A relayout walks once.
  - `layout_may_change` follows only the damaged subtrees.
- **On the device:** not measured (H1). At an estimated 10-20x the host's time, a walk would be 10-20 ms.

### Bugs found in `cost.rs` and the note

- **The note re-cut itself:**
  - The note appended after a cut was not in the cut's budget.
  - When the cut fell within one note (about 5 KB) of the budget, the next relayout found the styled note over it. It cut the note, appended a new one and redrew the whole screen, on every relayout.
  - `data-shown` was then recomputed from the new note's reused slab slot.
  - Fixed: the cut leaves room for the note (`cost::NOTE`), and a later cut can only lower `data-shown` (`later_resolves_keep_the_cut_and_its_note`).
- **A comment after `</body>` emptied the body:** html5ever puts it under `<html>`, after the body. When it was the first node over the budget, the cut treated it like head content and dropped the whole body. Fixed: it goes on its own (`a_comment_after_the_body_does_not_empty_it`).
- **Mid-word cuts after an early line break:**
  - A text cut looked for the last line break and fell back to a word break only if there was none.
  - A line break in the first half failed the half-way check, so the text was cut mid-word.
  - Fixed: a word break in the second half is tried next (`a_long_text_with_an_early_line_break_is_cut_at_a_word`).
- **Checked, no bug:**
  - UTF-8: `keep_text` is moved back to a char boundary before slicing.
  - The cut position in `data-shown` is within a parse chunk.
  - The head is never cut.
  - `trim` drops the later siblings of each ancestor, so no node is left dangling (`a_long_page_is_cut_short_with_a_valid_tree_and_a_note`).

### Gate

- **Committed pages:** `heap-cap` under the 12 and 18 MB caps. Unchanged within 0.02 MB, with the same shown KB as in docs/m1/heap.md.
  - Highest engine heap: 10.63 MB (`heap-cap-pseudo`).
  - Device totals: at most 14.26 MB.
  - `FileNet` answers every request in one tick, so these pages were already idle at their first cut.
- **Rerun on main `3b8d6f1` and again on `91ebbe4` (with the keyboard rows of #34), same numbers both times:** the keyboard rows are the same as on main. The cut page twice with the keyboard shown is 9.31 MB, and the heaviest page twice is 11.51 MB (15.13 MB device total).
- **Fetched pages:** not rerun; they are not in the repository.
  - A page with images and no head `<link>` was cut with its images in flight even under `FileNet`. It now shows more and peaks higher.
  - The pages in the docs/m1/heap.md table link their CSS from the head, so they should not change, but this is unverified.

## Measured bytes (2026-12-08)

ADR 0026 added the layer; ADR 0030 (docs/js/measured-redesign.md) replaced its reading and its cut rule. The owner's decision of 2026-12-08 reverses the rule of `eng-cut-after-style` that the core reads no allocator: the count-based cut above stays the first layer, and a check on measured bytes is the second (details and limits: docs/js/budget-gap.md, "Two layers").

- **Hook:** `Config::heap`, the counting allocator's reading (bytes, live blocks, bytes in internal RAM, the render's peak). Binaries declare `alloc::CountingAlloc` as the global allocator (boards, desktop, `tools/measure`); the reading is the engine's own Rust bytes, so other tasks' and C's bytes (Wi-Fi, TLS) never cut a page. `None` keeps the estimate alone.
- **The page's bytes:** `real`, the reading less what holders report that is not the page's (the strip cache, the keyboard, bodies held in the net and the store), plus the allocator's cost per block, less the base taken when the document started and 512 KB for the document's fixed part (`DOC_FIXED`).
- **What the estimate missed:** `under = real - made`, where `made` is what the estimate says the page made. `under` rises only at a settled reading (nothing delivered, decoded or in flight), so a transient never cuts; it falls at any.
- **Checks:** in the cut check before each layout, after each layout before painting (up to 4 rounds of cut and layout), and in the scripts' room.
- **Cut:** the cut's budget is the lower of the estimate's and the measured one (the layout beside the page's other bytes, `under` and the paint's headroom within `page_heap`). A later check cuts again only when `under` rose past what the last cut charged; bytes a cut cannot give back never empty the page, and a cut that changed nothing is not repeated. Script writes are refused once the page's bytes leave no room (logged once). The warning "page over its heap budget by measurement" is logged only for a cut the measured layer made.
- **Paint gate:** a render waits while `real` plus the paint's headroom does not fit `page_heap`, until a check finds nothing left to cut. The board's heap alarm (`Config::heap_alarm`) refuses growth and cuts for a line it crosses. It never aborts; one step can still overshoot by its own under-count.

