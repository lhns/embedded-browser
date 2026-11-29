# M1: cut a too-large page short instead of rejecting it

Date: 2026-11-29. Design and prototype; implemented on main as described in "Owner decisions" below. This design fixes roadmap `eng-defect-nodes-over-heap-abort`: pages between about 8 k text-heavy nodes and the 20 k limit run out of heap and abort.

**Superseded in part the same day:** the weights, reserves and `page_heap` below were refit, and the navigation overhead was found and removed. See [Refit and navigation](#refit-and-navigation-2026-11-29). The sections before it are kept as measured then.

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
- **Images** are exact at 4 B per pixel: RGBA8, one copy in Blitz's image cache.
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
  - The fixed part is raster scratch and the first style pass.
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
  - **Image:** costs 4 B per pixel from `image_pixels()`. Over `page_heap - ledger - css_reserve`, use the placeholder. Otherwise add it to the ledger.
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

**Re-fitting:**

- Run `python tools/measure/ledger_fit.py gen <dir>` for the generated shapes, and fetch real pages with `testpages/fetch.sh`.
- Run `measure parse-stats <page>` and (wasm) `heap-cap-page <page> --page-heap-mb 1000` on each.
- Run `ledger_fit.py fit <stats> <meas>` for the bound and the leave-one-out misses.
- Round up, and re-check with `heap-cap`.
