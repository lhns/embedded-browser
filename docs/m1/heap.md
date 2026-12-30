# M1 heap: where it goes and which pages fit

Date: 2026-11-28, updated 2026-11-29 (fork levers 5 and 6, node pre-scan: see [the 2026-11-29 section](#2026-11-29-fork-levers-5-and-6-and-the-node-pre-scan)) and 2026-11-30 ([style, then cut](#style-then-cut-2026-11-30)). Roadmap nodes `eng-m1-heap-text-pages`, `eng-fork-text-heap`, `eng-defect-parse-before-node-limit`. All numbers are wasm32-wasip1 (32-bit layout, docs/m0/host-results.md), in MiB written as MB, as in the rest of the repo.

## Current behaviour (as of 2026-12-01)

Source: CI run 46639853015 (main 2e3646b, 2026-12-01), step "Heap cap" of job heap-cap, wasm32-wasip1, caps 12 MB engine heap and 18 MB device total (engine plus strip cache), S3 tier (4 MB engine) reported only. The generated rows exist in CI only; fetched pages are not part of CI.

- **Gate:** the engine heap (without the strip cache) must stay at most 12 MB and engine plus strips at most 18 MB, after a worst case: scroll the cache full, then navigate to the heaviest page of the run. Both caps are enforced in the allocator.
- **Pages are cut, not rejected:** `Limits::page_heap` 9 MB (docs/m1/truncate.md). Highest engine heap in CI: 10.65 MB (`heap-cap-pseudo`); bigpage, the heaviest whole page, 10.11 MB. Highest device total: 14.28 MB.
- **Keyboard:** `Browser::keyboard_bytes()` is 737 280 B at 1024x600 (720 KB), freed on hide. The gate rows with the keyboard shown: cut page twice 9.31 MB engine / 12.94 MB total; heaviest page (`heap-cap-pseudo`) twice 11.51 MB / 15.13 MB.
- **S3 tier (engine 4 MB):** dashboard, article, links and `heap-cap-hidden` fit; bigpage and every cut page are over.

| page | engine heap MB (cap 12) | strip cache MB | device total MB (cap 18) | S3 tier | shown KB |
|---|---|---|---|---|---|
| dashboard | 1.29 | 1.19 | 14.26 | fits | all |
| article | 3.19 | 3.62 | 14.28 | fits | all |
| links | 1.72 | 3.06 | 14.26 | fits | all |
| bigpage | 10.11 | 3.62 | 14.28 | over | all |
| textpage | 8.32 | 3.62 | 14.28 | over | 87 of 100 |
| heap-cap-oversized | 8.26 | 3.62 | 14.28 | over | 53 of 526 |
| heap-cap-truncated | 8.53 | 3.62 | 14.28 | over | 166 of 1712 |
| heap-cap-pre | 8.81 | 3.62 | 14.28 | over | 63 of 1355 |
| heap-cap-prose | 10.02 | 3.62 | 14.28 | over | 220 of 1602 |
| heap-cap-grid | 9.70 | 3.62 | 14.28 | over | 75 of 886 |
| heap-cap-pseudo | 10.65 | 3.62 | 14.28 | over | 24 of 86 |
| heap-cap-inline | 9.17 | 3.62 | 14.28 | over | 77 of 270 |
| heap-cap-cells | 9.66 | 3.62 | 14.28 | over | 14 of 79 |
| heap-cap-hidden | 3.64 | 1.19 | 14.26 | fits | 146 of 704 |

Where the heap goes (per-node, per-block and per-character costs, levers) is in the sections below; those are dated measurements, not CI output.

## History (everything below is dated and partly superseded)

The sections below are the investigation as it happened, 2026-11-28 to 2026-11-30. Superseded: the Verdict figures (before the strip-cache gate and the cut), the gate tables before the last one in "Pages are cut short" (and its refit and "Style, then cut" successors), the 8.5 and 9 MB ledger-era budgets, and the node-limit proposal (not taken). The "Where the heap goes" attribution and the levers table remain the best account of the engine's heap shape, as of their dates (levers 5 and 6 are done).

## Verdict (2026-11-29, superseded by the section above)

Updated 2026-11-29, after the fork levers. The 2026-11-28 figures further down are kept as measured then.

- **P4, 12 MB:** text no longer sets the peak; the first render does.
  - **Load:** after the Blitz/Parley fork changes, every measured page settles under 12 MB: ESP32 10.76 MB (was 12.58), textpage 8.71 (was 13.73).
  - **Render:** since the strip cache (M1 slice 3), the first screen adds about 1.7-2.0 MB on top of the settled heap on every page. About 1.25 MB of that is the screen's strips (20 bands of 32 rows x 1024 px x 2 B); the rest is band raster scratch.
  - **Gate peak, ESP32: 12.53 MB with the strips (was 12.97).** The strips are no longer counted in the 12 MB: since the owner's decision of 2026-11-29 they have their own number (see [the gate section](#2026-11-29-the-gate-counts-the-strip-cache)). Without them the ESP32 peaks at 11.50 MB.
  - **Fits under the gate:** textpage 10.34, Home automation 11.14, bigpage 10.83.
- **Too many nodes:** documents whose tag count is over `Limits::dom_nodes` are now rejected before parsing. Einstein peaks at 1.93 MB (the placeholder page) instead of 13.72.
- **Long article is still out of reach:** an Einstein prefix of 7.5 k nodes, without its images, already needs 11.8 MB; 10 k nodes need 15.5 MB.
- **S3, 4 MB:** unchanged: dashboards, link lists and small articles (the corpus pages peak at 2.4-4.2 MB with the strip cache, settle at 0.7-2.4 MB).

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

## 2026-11-29: the gate counts the strip cache

Owner decision `eng-decide-strip-cache-in-gate`: the scroll buffer counts as device memory. `heap-cap` (`tools/measure/src/heap_cap.rs`) now reports and gates two numbers per page.

- **Engine heap, at most 12 MB.** The live heap without the strip cache, over the whole run. Strip bytes are measured, not subtracted: with the `alloc-tag` feature the core raises a flag while the cache allocates a band buffer, the counting allocator tags those blocks (`Cat::Strip`) and tracks the engine peak apart from the total. Each run asserts that the tagged bytes equal `Browser::strip_cache_bytes()` (they do, to the byte: 3 801 088 B for a full cache).
- **Device total, at most 18 MB.** Engine plus strip cache, after a worst-case run: load the page, scroll until the cache holds its configured maximum (or the page ends), navigate to the heaviest page of the run (a first pass finds it) and scroll that. The second page's parse and resolve peak is in the number. Short pages cannot fill the cache (dashboard 1.19 MB, links 3.06, hn-front 2.56 of 3.63 MB); the second page does.
- Both caps are enforced in the allocator (an allocation over a cap fails and the run aborts). The S3 tier (engine heap at most 4 MB) was reported only here; since 2026-12-01 it is gated, see the last section.

### Budget behind 18 MB (estimate until H1)

P4 board with 32 MB PSRAM:

| item | MB |
|---|---|
| PSRAM | 32 |
| display framebuffers, 1024x600 RGB565, double-buffered | -2.4 |
| network and TLS reserve | -1 |
| JS reserve (J1 target) | -1 |
| ESP-IDF, Wi-Fi through esp-hosted, task stacks | -2 |
| fonts (mmapped from flash) | 0 |
| remainder | 25.6 |
| fragmentation margin, 25-30 % of the remainder | -7.7 to -6.4 |
| **engine heap plus strip cache** | **18** |

These are planning figures, not measurements: the table stays an estimate until the hardware gate H1 shows the real PSRAM use. The allocator overhead per block is not counted by the gate (about 0.5-0.8 MB on the device) and sits inside the margin. The S3 tier stays informational. `Config::strip_margin` must be set per board: the 1024x600 default of 600 rows is 3.6 MB (3 801 088 B); 800x480 with margin 600 is about 2.7 MB of strips (2 764 800 B), a lot on an 8 MB S3 chip (roadmap H2 and M3).

### Results (wasm32-wasip1, 2026-11-29)

All pages pass. The second page of the worst case was ESP32 (the largest engine heap). Engine heap is the first page's own run (load, settle, first screen, scrolling to fill the cache); the device total is the highest peak of the whole run.

| page | engine heap MB (gate 12) | strip cache MB | device total MB (gate 18) | gate |
|---|---|---|---|---|
| dashboard | 1.29 | 1.19 | 15.22 | pass |
| article | 3.19 | 3.62 | 15.37 | pass |
| links | 1.72 | 3.06 | 15.21 | pass |
| hn-front (fetched) | 2.24 | 2.56 | 15.27 | pass |
| bigpage | 10.10 | 3.62 | 15.41 | pass |
| textpage | 9.26 | 3.62 | 15.32 | pass |
| wikipedia-home-automation (fetched) | 10.29 | 3.62 | 15.46 | pass |
| wikipedia-esp32 (fetched) | 11.50 | 3.62 | 15.47 | pass |
| wikipedia-einstein (fetched, placeholder) | 1.93 | 1.19 | 15.15 | pass |
| heap-cap-oversized (generated, placeholder) | 0.66 | 1.19 | 15.15 | pass |

The device total is the second page (ESP32, 11.50 MB) plus the full cache (3.62 MB) plus about 0.35 MB of leftover, whichever first page precedes it. The engine heap column is lower than the 2026-11-29 rows above for the same pages because the strips are excluded, and slightly higher on bigpage and home automation because scrolling the whole cache adds raster scratch.

### Navigation frees the old page first (since this change)

It did not. The old document was replaced only after the new one was parsed, so a navigation needed both. Measured on wasm, bigpage to bigpage:

| | engine heap peak MB | device total peak MB |
|---|---|---|
| before the fix (old page alive during the parse) | 15.93 | 19.73 (over 18) |
| after (`parse` drops the old document first) | 10.95 | 14.75 |

The fix is one line in `Engine::parse`. The strip buffers are not freed: `Strips::clear` keeps them in a pool, so they are reused by the new page, which is what the device total assumes. Roadmap `eng-defect-navigation-overlap`.

### Pages of 10 k to 20 k nodes abort under the cap

The node limit stays 20 000 (owner decision `eng-decide-dom-nodes-limit`). Generated text-heavy pages (paragraphs with bold and links, about 9 nodes each), wasm32, `heap-cap-page` under the P4 caps (12 MB engine, 18 MB total):

| page | nodes | engine heap peak uncapped MB | under the 12 MB cap |
|---|---|---|---|
| nodes12k | about 12 000 | 15.88 (settled peak 15.57) | **aborts: memory allocation failed** |
| nodes15k | about 15 000 | 18.99 (settled peak 18.67) | **aborts: memory allocation failed** |

So a page between roughly 8 k text-heavy nodes (ESP32, 7.7 k, fits at 11.50 MB) and the 20 k limit is accepted and then runs the heap out: an abort, not the placeholder ADR 0003 asks for. Fixed the same day by cutting such pages short (roadmap `eng-defect-nodes-over-heap-abort`, docs/m1/truncate.md, the section below).

### Pages over the heap are cut short (2026-11-29)

`Limits::page_heap` (8.5 MB) stops the parse by an estimate of the engine heap (docs/m1/truncate.md); the node limit is a stop, not a rejection. heap-cap on wasm32-wasip1, caps 12 MB engine and 18 MB total, fetched pages included (same corpus as above; the first four rows are unchanged):

| page | engine heap MB (gate 12) | strip cache MB | device total MB (gate 18) | gate |
|---|---|---|---|---|
| dashboard | 1.29 | 1.19 | 13.91 | pass |
| article | 3.19 | 3.62 | 14.80 | pass |
| links | 1.72 | 3.06 | 14.24 | pass |
| bigpage | 10.10 | 3.62 | 14.80 | pass |
| textpage | 9.26 | 3.62 | 14.80 | pass |
| hn-front (fetched) | 2.24 | 2.56 | 13.91 | pass |
| wikipedia-einstein (fetched, cut short) | 10.53 | 3.62 | 14.81 | pass |
| wikipedia-esp32 (fetched, cut in the references) | 9.90 | 3.62 | 14.80 | pass |
| wikipedia-home-automation (fetched) | 9.97 | 3.62 | 14.81 | pass |
| heap-cap-oversized (generated, 50 k nodes of `<p>`, cut short) | 10.99 | 3.62 | 14.80 | pass |
| heap-cap-truncated (generated, about 18 k heavy nodes, cut short) | 6.73 | 3.62 | 14.80 | pass |
| heap-cap-pre (generated, 1.4 MB in one `<pre>`, cut short) | 8.53 | 3.62 | 14.80 | pass |
| heap-cap-oversized then heap-cap-truncated (navigation onto a cut page) | 11.12 | 3.62 | 14.75 | pass |

- **Heaviest page of the run:** heap-cap-oversized (10.99 MB), so every other page is followed by a navigation to it. Pre-fix, the same navigation from the long `<pre>` page peaked at 13.8 MB and aborted: the renderer kept scratch from the largest page it had painted (about 2.7 MB, the size of the leftover; not isolated further). `parse_until` now drops it next to the old document. The device totals fell by 0.4 to 1.3 MB against the table above (15.2 to 15.5 before).
- **The bound did not hold for every shape** (refit in the next section): the ledger charges `<p>n</p>` blocks (two nodes each) at 7.5 MB plus the fixed 2.4 MB, 9.9 MB, and heap-cap-oversized measures 10.99 MB. It passes because the 1 MB image reserve is unused on that page. The fit set of docs/m1/truncate.md had no page with so few nodes per block (roadmap `eng-defect-ledger-light-blocks`).
- **Navigation overhead:** found and removed the same day, see the next section (roadmap `eng-nav-heap-overhead`).
- The generated pages are written by `measure heap-cap` under `target/`.

### Refit, and navigation frees the old page first (2026-11-29)

Two changes, detailed in [docs/m1/truncate.md, Refit and navigation](truncate.md#refit-and-navigation-2026-11-29):

- **Ledger:** refit with a per-box weight.
- **Navigation:** the extra was the new document's HTML arriving while the old page was still alive, so the old page is now freed when a navigation starts.

**Gate:** heap-cap on wasm32-wasip1 under the 12 and 18 MB caps, `page_heap` 9 MB, fork `6ab4e72b`.

- **Navigation target:** bigpage, the heaviest page of the run (10.10 MB, shown whole), so every page is followed by a navigation to it.
- **`held-` pages:** fetched after the fit, not in it.
- **Not committed:** pages under `fetched/`, written by `testpages/fetch.sh` with more `fetch` lines.
- **Moon:** its 2.1 MB of HTML is over `Limits::document_bytes`, so it gets the placeholder.

| page | engine heap MB (gate 12) | strip cache MB | device total MB (gate 18) | P4 gate | S3 tier (engine ≤4 MB, informational) | shown KB |
|---|---|---|---|---|---|---|
| dashboard | 1.29 | 1.19 | 13.66 | pass | fits | all |
| article | 3.19 | 3.62 | 13.50 | pass | fits | all |
| links | 1.72 | 3.06 | 13.66 | pass | fits | all |
| bigpage | 10.10 | 3.62 | 13.66 | pass | over | all |
| textpage | 7.33 | 3.62 | 13.50 | pass | over | 73 of 100 |
| gnu-bash-manual | 5.65 | 3.62 | 13.50 | pass | over | 95 of 1016 |
| held-archwiki-install | 5.19 | 3.62 | 13.50 | pass | over | all |
| held-python-classes | 5.55 | 3.62 | 13.50 | pass | over | 96 of 105 |
| held-wikipedia-linux | 9.02 | 3.62 | 13.51 | pass | over | 264 of 961 |
| held-wikipedia-moon | 0.58 | 1.19 | 13.66 | pass | fits | all |
| held-wikipedia-paris | 9.71 | 3.62 | 13.51 | pass | over | 263 of 1831 |
| held-wikipedia-photosynthesis | 8.87 | 3.62 | 13.51 | pass | over | 240 of 950 |
| held-wikipedia-tokyo | 9.94 | 3.62 | 13.51 | pass | over | 267 of 1880 |
| hn-front | 2.23 | 2.56 | 13.66 | pass | fits | all |
| mdn-array | 5.52 | 3.62 | 13.51 | pass | over | 152 of 239 |
| rust-book-ch4 | 3.10 | 3.62 | 13.51 | pass | fits | all |
| wikipedia-berlin | 9.82 | 3.62 | 13.51 | pass | over | 260 of 1688 |
| wikipedia-einstein | 9.34 | 3.62 | 13.51 | pass | over | 275 of 1818 |
| wikipedia-esp32 | 8.44 | 3.62 | 13.51 | pass | over | 140 of 342 |
| wikipedia-home-automation | 8.75 | 3.62 | 13.51 | pass | over | 273 of 317 |
| wikipedia-list-countries | 8.96 | 3.62 | 13.52 | pass | over | 332 of 1116 |
| wikipedia-python | 8.47 | 3.62 | 13.51 | pass | over | 259 of 983 |
| wikipedia-rust | 7.89 | 3.62 | 13.51 | pass | over | 220 of 1051 |
| wikipedia-wwi | 9.16 | 3.62 | 13.51 | pass | over | 277 of 1665 |
| heap-cap-oversized | 7.50 | 3.62 | 13.50 | pass | over | 46 of 526 |
| heap-cap-truncated | 6.06 | 3.62 | 13.50 | pass | over | 120 of 1712 |
| heap-cap-pre | 8.12 | 3.62 | 13.50 | pass | over | 59 of 1355 |
| bigpage then heap-cap-truncated | 10.10 | 3.62 | 13.66 | pass | | |

**Stress run:** the fit's tightest shapes, at sizes that are cut short (generated by `tools/measure/ledger_fit.py gen` and `heap_cap.rs`). Before the second refit, the prose and `<pre>` rows aborted.

| page | engine heap MB (gate 12) | strip cache MB | device total MB (gate 18) | P4 gate | S3 tier (engine ≤4 MB, informational) | shown KB |
|---|---|---|---|---|---|---|
| gen-ablock-4000 | 8.91 | 3.62 | 13.44 | pass | over | 87 of 111 |
| gen-details-2000 | 8.24 | 3.62 | 13.44 | pass | over | 68 of 109 |
| gen-form-2000 | 9.28 | 3.62 | 13.44 | pass | over | 62 of 154 |
| gen-p-mid-3000 | 7.27 | 3.62 | 13.44 | pass | over | 104 of 218 |
| gen-pdense-8000 | 7.04 | 3.62 | 13.44 | pass | over | 10 of 31 |
| gen-tddense-500 | 8.79 | 3.62 | 13.44 | pass | over | 13 of 26 |
| stress-cell | 8.91 | 3.62 | 13.44 | pass | over | 87 of 886 |
| stress-flex | 9.40 | 3.62 | 13.44 | pass | over | 87 of 886 |
| stress-grid | 9.74 | 3.62 | 13.44 | pass | over | 87 of 886 |
| stress-iblock | 9.49 | 3.62 | 13.44 | pass | over | 87 of 886 |
| stress-p-12k | 9.35 | 3.62 | 13.44 | pass | over | 198 of 1596 |
| stress-p-1k | 8.29 | 3.62 | 13.44 | pass | over | 187 of 1610 |
| stress-p-4k | 9.06 | 3.62 | 13.44 | pass | over | 196 of 1602 |
| stress-pre-15k | 9.82 | 3.62 | 13.44 | pass | over | 198 of 1612 |
| stress-pre-8k | 9.48 | 3.62 | 13.44 | pass | over | 198 of 1602 |

- **Device totals:** at most 13.66 MB (14.81 before).
- **Navigation row:** heap-cap-truncated is now 1.8 MB of HTML, close to `document_bytes`. Its peak is bigpage's own 10.10 MB.
- **Bound:** every page's bound is at most 2.0 + 9 = 11 MB. The highest measured engine heap is 10.10 MB.
- **CI gate:** also runs a prose page (`heap-cap-prose`) and a grid of links (`heap-cap-grid`).

### Style, then cut (2026-11-30)

The page is styled before it is cut, and the cut counts what is shown and what makes a box ([docs/m1/truncate.md, Style, then cut](truncate.md#style-then-cut-2026-11-30)).

**Gate:** heap-cap on wasm32-wasip1 under the 12 and 18 MB caps, `page_heap` 9 MB, fork `6ab4e72b`.

- **Navigation target:** wikipedia-list-countries, the heaviest page of the run (10.68 MB).
- **New generated rows:** `heap-cap-pseudo` (`::before`/`::after`; it aborts on main), `heap-cap-inline`, `heap-cap-cells` and `heap-cap-hidden`.
- **New last row:** a reload of the largest document (1.8 MB of HTML).
- **Not committed:** `held-` and other fetched pages, as before.

| page | engine heap MB (≤12) | strip cache MB | device total MB (≤18) | P4 gate | S3 tier (engine ≤4 MB, informational) | shown KB |
|---|---|---|---|---|---|---|
| dashboard | 1.29 | 1.19 | 14.28 | pass | fits | all |
| article | 3.19 | 3.62 | 14.10 | pass | fits | all |
| links | 1.72 | 3.06 | 14.28 | pass | fits | all |
| bigpage | 10.11 | 3.62 | 14.10 | pass | over | all |
| textpage | 8.32 | 3.62 | 14.10 | pass | over | 87 of 100 |
| gnu-bash-manual | 6.47 | 3.62 | 14.10 | pass | over | 116 of 1016 |
| held-archwiki-install | 5.19 | 3.62 | 14.10 | pass | over | all |
| held-python-classes | 5.86 | 3.62 | 14.10 | pass | over | all |
| held-wikipedia-linux | 9.58 | 3.62 | 14.10 | pass | over | 284 of 961 |
| held-wikipedia-moon | 0.58 | 1.19 | 14.28 | pass | fits | all |
| held-wikipedia-paris | 9.93 | 3.62 | 14.10 | pass | over | 268 of 1831 |
| held-wikipedia-photosynthesis | 9.69 | 3.62 | 14.10 | pass | over | 284 of 950 |
| held-wikipedia-tokyo | 10.18 | 3.62 | 14.10 | pass | over | 271 of 1880 |
| hn-front | 2.25 | 2.56 | 14.28 | pass | fits | all |
| mdn-array | 6.92 | 3.62 | 14.10 | pass | over | all |
| rust-book-ch4 | 3.10 | 3.62 | 14.10 | pass | fits | all |
| wikipedia-berlin | 10.15 | 3.62 | 14.10 | pass | over | 262 of 1688 |
| wikipedia-einstein | 9.67 | 3.62 | 14.10 | pass | over | 291 of 1818 |
| wikipedia-esp32 | 9.43 | 3.62 | 14.10 | pass | over | 185 of 342 |
| wikipedia-home-automation | 9.59 | 3.62 | 14.10 | pass | over | all |
| wikipedia-list-countries | 10.68 | 3.62 | 14.28 | pass | over | 353 of 1116 |
| wikipedia-python | 9.27 | 3.62 | 14.10 | pass | over | 289 of 983 |
| wikipedia-rust | 9.99 | 3.62 | 14.10 | pass | over | 266 of 1051 |
| wikipedia-wwi | 9.49 | 3.62 | 14.10 | pass | over | 299 of 1665 |
| heap-cap-oversized | 8.26 | 3.62 | 14.10 | pass | over | 53 of 526 |
| heap-cap-truncated | 8.43 | 3.62 | 14.10 | pass | over | 167 of 1712 |
| heap-cap-pre | 8.80 | 3.62 | 14.10 | pass | over | 63 of 1355 |
| heap-cap-prose | 10.03 | 3.62 | 14.10 | pass | over | 220 of 1602 |
| heap-cap-grid | 9.70 | 3.62 | 14.10 | pass | over | 75 of 886 |
| heap-cap-pseudo | 10.64 | 3.62 | 14.25 | pass | over | 24 of 86 |
| heap-cap-inline | 9.17 | 3.62 | 14.10 | pass | over | 77 of 270 |
| heap-cap-cells | 9.66 | 3.62 | 14.10 | pass | over | 14 of 79 |
| heap-cap-hidden | 3.63 | 1.19 | 14.28 | pass | fits | 146 of 703 |
| wikipedia-list-countries then heap-cap-truncated | 10.67 | 3.62 | 14.28 | pass | | |
| heap-cap-truncated then heap-cap-truncated | 8.43 | 3.62 | 12.04 | pass | | |

- **Device totals:** at most 14.28 MB (13.66 before). The navigation target is heavier.
- **Highest engine heap:** 10.68 MB for a real page, 10.64 MB for a generated one.
- **Stress run:** the tight shapes of the fit, cut short. All pass, highest 11.01 MB (`gen-pseudo-2000`), then `gen-pres-15k-24` and `stress-pre-15k` at 10.30 and 10.68 MB.

## 2026-11-29: fork levers 5 and 6, and the node pre-scan

Both columns measured today on the same pages and machine: "before" is main at f07c6ed (fork 0abb928, with `compact_text`), "after" is this branch. ESP32 and Einstein were fetched again on 2026-11-29 (ESP32 now 7668 nodes), so the 2026-11-28 rows above are not comparable with these. `heap-cap-page` under a 64 MB cap, one screen rendered through the core API.

| page | gate peak MB, before → after | settled peak MB | live after load MB |
|---|---|---|---|
| dashboard | 2.45 → 2.43 | 0.78 → 0.70 | 0.72 → 0.70 |
| article | 4.25 → 4.21 | 3.19 → 2.36 | 2.40 → 2.36 |
| links | 2.84 → 2.83 | 1.46 → 1.25 | 1.21 → 1.20 |
| hn-front (fetched) | 3.38 → 3.38 | 1.83 → 1.73 | 1.67 → 1.67 |
| bigpage | 11.01 → 10.83 | 10.55 → 9.09 | 9.26 → 9.09 |
| textpage (now gated) | 13.73 → 10.34 | 13.73 → 8.71 | 9.19 → 8.71 |
| wikipedia-home-automation (fetched) | 11.39 → 11.14 | 10.20 → 9.56 | 9.56 → 9.31 |
| wikipedia-esp32 (fetched, 7668 nodes) | 12.97 → **12.53** | 12.58 → 10.76 | 10.95 → 10.51 |
| wikipedia-einstein (fetched, 28 k nodes) | 13.72 → 1.93 (rejected before parse) | 13.72 → 1.93 | 0.27 → 0.27 |
| heap-cap-oversized (generated, 50 k nodes) | 15.86 → 1.75 | | |

`heap-attr` (engine bypassed, one screen in bands, no strip cache), retained after render:

| retained MB, before → after | textpage | bigpage | wiki home automation | wiki ESP32 |
|---|---|---|---|---|
| Parley text layouts | 8.15 → 4.10 | 2.81 → 1.62 | 2.49 → 1.60 | 4.31 → 2.26 |
| list markers | 1.18 → 0.03 | 0.35 → 0.03 | 0.28 → 0.04 | 0.34 → 0.08 |
| Taffy | 1.25 → 1.25 | 0.37 → 0.37 | 0.50 → 0.50 | 0.87 → 0.87 |
| total retained | 13.70 → 8.51 | 10.50 → 8.98 | 10.24 → 9.11 | 12.63 → 10.32 |
| peak | 13.95 → 8.75 | 11.07 → 9.56 | 10.60 → 9.46 | 13.19 → 10.89 |

- **Lever 5, done** (lhns/blitz `27b09114`, lhns/parley `19a5853`). Blitz shrinks each text layout and its text right after building it, and the line buffers after the `PerformLayout` line break, with a new `Layout::shrink_to_fit` in our Parley fork. The fork's shaper no longer reserves a glyph slot per character. It removes the slack at the peak, not only afterwards, so `compact_text` (lever 1) is gone from engine.rs: the fork gives lower live heaps than the clone did (textpage 8.71 against 9.19 MB).
- **Lever 6, done** (lhns/blitz `3a24a393`, `256e6804`). Outside markers are still Parley layouts, but items with the same computed style and marker share one behind an `Arc`, so a bullet list builds one. Paint draws a shared marker as the item being painted, so a restyled item's bullet follows its own colour (test `a_restyled_list_item_paints_its_own_marker`). Numbered markers still get one layout each. Shape-drawn bullets would save the last 0.03-0.08 MB; not worth a paint change.
- **Defect, fixed in our code** (`engine::estimate_nodes`). Before parsing, the engine counts start tags, comments and text runs (raw-text elements as one node). It errs low: 91-99 % of the parsed count on the corpus and fetched pages (Einstein 27 016 of 28 043, ESP32 7560 of 7668). A document whose estimate is over `Limits::dom_nodes` gets the placeholder without being parsed. `heap-cap` now also runs a generated 50 k-node page: 1.75 MB with the pre-scan, 15.86 MB without.

### Node limit: proposal, not taken

`Limits::dom_nodes` stays 20 000: the owner decided on 2026-11-29 to keep it, so the proposal below was not taken (see the abort measured above). That is an owner call (roadmap `eng-defect-parse-before-node-limit`), and since the pre-scan it no longer guards the parse peak. Its remaining job is to refuse pages that parse but cannot be laid out in 12 MB.

| page | nodes | gate peak MB |
|---|---|---|
| bigpage | 2.5 k | 10.83 |
| textpage | 5.8 k | 10.34 |
| wiki home automation | 6.1 k | 11.14 |
| Einstein prefix, no images | 5 k | 9.34 |
| Einstein prefix, no images | 7.5 k | 11.79 |
| wiki ESP32 | 7.7 k | 12.53 |
| Einstein prefix, no images | 10 k | 15.50 |
| Einstein prefix, no images | 15 k | 19.32 |
| Einstein prefix, no images | 19.5 k | 25.02 |

- **Proposal: 10 000.** Every page measured to fit has at most 6.1 k nodes. Every article-like page from 10 k nodes up needs 15.5 MB or more, so 10 k refuses nothing that fits and shows a placeholder instead of running out of heap.
- **Node count is a blunt proxy.** Text and CSS decide: bigpage peaks at 10.8 MB with 2.5 k nodes. A lower limit (about 8 k) would also refuse ESP32-size articles, which come within 0.5 MB of fitting.

## Where the heap goes

`measure heap-attr <page>` (new, `tools/measure/src/attr.rs`) loads a page with style and layout in their own allocator phases. After the first screen it takes each owner's data out of every node and charges the freed bytes to that owner. It bypasses the engine, so on 2026-11-28 its Parley numbers were before compaction. Since the fork's lever 5, layouts are compact when built, so it sees them as the engine does.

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

**Rule of thumb (32-bit, at peak, 2026-11-28, before levers 5 and 6):**

> 0.4 MB + 0.45 KB per DOM node + 1.1 KB per CSS rule + 2.5 KB per text block + 52 B per character + 2.4 KB per list item + 0.4 KB per box + 4 B per decoded image pixel + 0.5 MB raster, plus 0.5-0.8 MB allocator overhead on the device.

It predicts textpage, bigpage and the home-automation article 2-9 % low. Since 2026-11-29, Parley's share is about halved (the text block and character terms) and list items cost almost nothing. The strip cache also adds about 1.25 MB of screen strips to the raster term.

## Levers

Savings are at the gate peak unless marked "live", which means the live heap after load: the headroom for scrolling, JS and late images. "Est." means not measured.

| # | lever | where | saves | invasiveness |
|---|---|---|---|---|
| 1 | Compact Parley layouts right after each `resolve()` (swap in an exact-size clone) | our code, done 2026-11-28, **removed 2026-11-29** (lever 5 replaces it) | peak 0.6-1.05 MB (with lever 2); live 1.3 MB (bigpage), 1.9 MB (ESP32), 4.7 MB (textpage) | low: 14 ms per 2000 layouts (wasm under Node on the host), only for layouts rebuilt since the last resolve |
| 2 | Bound vello_cpu's image cache to the current band | our code, **done** | 0.1-0.3 MB while scrolling (`heap-attr --scroll`); about 0.07 MB on the first screen | low: images are converted again when they come back into view |
| 3 | Lower `Limits::dom_nodes` toward the heap, with a cheap tag count before parsing | our code: **pre-scan done** 2026-11-29; limit proposed at 10 k, not changed (owner call) | avoids the 13.6 MB parse peak on pages that are rejected anyway | low |
| 4 | Band height | our code (config) | measured: 0 at the peak for 16 px, since the render no longer sets the peak; 64 px adds 0.24 MB on Home automation | keep 32 px |
| 5 | Shrink Parley buffers as they are built, so the peak drops too, not only the live heap | Blitz and Parley forks, **done** 2026-11-29 (measured: Parley 8.15 → 4.10 MB on textpage) | est. 4.0 MB (textpage), 2.0 MB (ESP32), 1.2 MB (bigpage), 0.9 MB (home automation) | low to medium |
| 6 | Shared or shape-drawn list markers instead of a Parley layout per `li` | Blitz fork, **done** 2026-11-29 (shared; markers 1.18 → 0.03 MB on textpage) | 1.1 MB (textpage), 0.3 MB (ESP32), 1.7 MB (Einstein), measured as the marker share | medium |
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

### Fork changes (lhns/blitz; lhns/parley where noted)

Changes 1 and 2 are done (2026-11-29, ADR 0009 amendment); change 3 is a separate decision.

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

## What was implemented (history: it names the old `engine.rs`, `estimate_nodes` and `compact_text`)

- **`crates/embedded-browser/src/engine.rs`**, both levers measured above:
  - `compact_text` ran right after every `doc.resolve()` (2026-11-28). It was removed on 2026-11-29: the fork shrinks layouts as they are built (lever 5).
  - `estimate_nodes` counts a document's nodes before it is parsed (2026-11-29).
  - `new_renderer` gives vello_cpu an image cache with no byte budget.
- **`tools/measure`:**
  - `heap-attr` (with `--scroll`), plus `style` and `layout` allocator phases.
  - `heap-cap-page` prints engine and total peaks (first page, navigation, second page), the strip bytes, `settled_peak` and `settled_live`, and takes `--band`, `--cap-mb` (engine), `--total-cap-mb` and `--next <page>`.
  - `heap-cap` ran textpage as an informational case under a 64 MB cap; since 2026-11-29 it is gated, and a generated 50 k-node page checks the pre-parse rejection.
- **`testpages/textpage.html`:** generated by `generate.py`. The other pages are unchanged byte for byte. No golden, no reference.

Reproduce:

```sh
cargo build -p measure --release --target wasm32-wasip1 && cargo build -p measure --release
MSYS_NO_PATHCONV=1 ./target/release/measure heap-cap --wasm target/wasm32-wasip1/release/measure.wasm --cap-mb 12 --total-cap-mb 18
MSYS_NO_PATHCONV=1 node tools/measure/wasi-run.mjs target/wasm32-wasip1/release/measure.wasm heap-attr /repo/testpages/textpage.html --scroll
```

## 2026-11-29: the on-screen keyboard

Roadmap node `eng-m1-onscreen-keyboard`. While a text field has focus the core draws a keyboard over the bottom 40 % of the screen (ADR 0003, slice 4; the API: docs/api.md). It allocates only while shown. The `heap-cap` gate measures it (below).

| item | bytes at 1024x600 | formula |
|---|---|---|
| RGB565 cache of the keyboard | 491 520 | `width * keyboard_height * 2` (1024 x 240) |
| RGBA scratch, one row | 245 760 | `width * (keyboard_height / 4) * 4` (1024 x 60) |
| **`Browser::keyboard_bytes()`** | **737 280** | freed when the keyboard hides |

vello_cpu's own canvas for one row (about the scratch's size) and Parley's font and layout contexts come on top and are not counted. The cache is framebuffer-class memory like the strip cache, so a board that is short on PSRAM can set `Config::keyboard` to false. With the keyboard shown the page's viewport is shorter, so the strip window shrinks by the same rows.

### The keyboard in the gate (2026-11-30)

Roadmap node `ci-keyboard-heap-gate`. Every generated `heap-cap` page starts with a text field at a fixed place (`#kbfield`). The three closing rows of the table (the heaviest page then the cut page, the cut page twice, the heaviest page twice) end by scrolling back to the top and tapping the field, so the keyboard shows on top of the full strip cache. Its pixels, vello_cpu's canvas and Parley's contexts are untagged, so they count inside the engine heap, which makes the engine gate stricter than the strip-style split (the keyboard is framebuffer-class memory like the strips) and keeps the unmeasured parts honest. The peaks after the tap must stay under both caps.

| row (wasm32-wasip1) | engine heap MB (cap 12) | device total MB (cap 18) |
|---|---|---|
| cut page twice, keyboard shown | 9.31 (8.53 before) | 12.94 |
| heaviest page (`heap-cap-pseudo`) twice, keyboard shown | 11.51 (10.66 before) | 15.14 |

`Browser::keyboard_bytes()` reads 720 KB there (the 737 280 B above, in MiB-rounded KB). The keyboard adds about 0.85 MB to the engine peak, so with `page_heap` at 9 MB the heaviest page keeps 0.49 MB of the 12 MB engine cap while the keyboard shows.

### The S3 gate and the image charge (2026-12-01)

Roadmap nodes `eng-defect-s3-page-heap-over-tier` and `eng-defect-image-undercharge`, from docs/m1/streaming-and-images.md.

- **The S3 tier is a gate.** Every page also runs with the S3 board's config (800 x 480, 512 KB documents, `page_heap` in `boards/shared-real/s3_budget.rs`, mirrored by `s3_config()` in `heap_cap.rs`), followed by a navigation to the P4's heaviest page, and the three keyboard rows run on it too. The S3 columns fail above `--s3-mb` (4). A document over the S3's 512 KB arrives cut at 512 KB (`Request::truncate`, chunk A1), with the cut note.
- **Before:** `page_heap` 3 MB bounded 2.0 + 3 = 5 MB, and the gate ran the P4 config for its S3 column. With documents cut at 512 KB, `bigpage` reached 4.88 MB, Wikipedia ESP32 4.26, Trump 4.25, USA 4.12, Obama 3.88 (MB are MiB, as everywhere here; the tier is 4.00).
- **After:** `page_heap` 2 MB and `js_heap` 1 MB (half of it, as 1.5 of 3 was), with the reserves scaled below. Gate pages stay at 2.82 MB or less (`bigpage`), the keyboard rows at 3.37, the fetched articles at 3.79 or less (Trump; USA 3.66, India 3.44). Shown: `bigpage` 266 to 152 KB of 640, Trump 68 to 63, USA 70 to 70, APOD 167 to 91, `article.html` 32 of 39. Trump's margin (0.2 MB) is thinner than the P4's; a 2.5 MB `page_heap` measured 3.58 MB for the gate pages and 3.80 for the heaviest keyboard row before the reserves were scaled, so 2 MB is the last step that keeps a margin.
- **Images cost 8 B per pixel** (`cost::IMAGE_PIXEL`), not 4: Blitz's RGBA plus vello_cpu's premultiplied copy. A flat charge, since the per-band reserve (4 B per pixel plus the room for the images a band draws) cannot know which images share a band when `deliver` runs. On the three APOD pages it costs one image each (16 shown, 13 grey, against 17 and 12) and the engine peak falls from 11.4-11.97 MB to 8.0-8.5 MB.
- **`heap-cap-photo`** is the regression row: a generated photo page (a 1000 x 1000 JPEG, two 800 x 500 PNGs and 14 JPEG thumbnails of 640 x 360, written by the tool, no third-party image). At 4 B per pixel it aborts on the 12 MB cap; at 8 B it peaks at 9.23 MB with the large picture shown and the other 16 images grey. `heap-cap-page` prints `images_shown` and `images_placeholder`; the table has a column for them.
- **Reserves scale with `page_heap`** (`cost::css_reserve`, `cost::image_reserve`): the P4's 1.25 MB stylesheet and 1 MB image reserves, capped at a quarter and an eighth of `page_heap`. The P4's 9 MB leaves them as they were (every P4 column of the gate is unchanged); the S3's 2 MB holds back 0.5 and 0.25 MB. Before, the first cut of an S3 page with a stylesheet or image still in flight held back 2.25 MB, more than the whole budget: after the 2 s wait the page was cut to nothing (test `the_reserves_scale_down_with_the_page_heap`: 0 bytes shown, against 14.9 KB idle; now 12.7 KB against 19.7 KB idle, the parse's stylesheet reserve being smaller too). `article.html` on the S3 shows 32 of 39 KB, was 29.
- **htmx on the S3:** 0.94-0.96 MB peak JS heap (docs/js/quickjs-emulated.md) against `js_heap` of 1 MB: tight, about 5-10 % headroom and none for growth. `js_heap` is the first cut's hold-back and the cap on script sources (htmx's 52 KB is far under); once scripts run, their room is `page_heap` less the page's ledger, about 1.5 MB for a small page and less for a page the cut filled. Raising `js_heap` to 1.25 MB would cost the page 0.25 MB; decide with the first S3 board run (H2).
