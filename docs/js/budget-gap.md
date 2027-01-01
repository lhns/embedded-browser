# The page budget against the bytes

Date: 2026-12-04. Why Home Assistant needed a `page_heap` 3.5 to 4.5 MB above what the process really allocates, what was over-charged, and what is left. Nothing here is specific to HA: the cause was a per-node charge that every script-built page pays.

## Short answer

- **The gap was one charge.** Every text node a script creates was charged an inline element's weight (1 610 B, `cost::script_text_unit`), whatever its text.
  - UI libraries keep thousands of empty text nodes as binding anchors. On wasm32 such a node holds 0.35 KB (0.47 KB under `white-space: pre`), and the layout bound already charges it 0.28 KB.
  - On HA's composed page (real Shadow DOM, 125 entities) that charge was **4.5 MB** of the 6.6 MB script charge, for about 2 900 nodes.
- **The fix (this PR):**
  - Text of only whitespace, or none, now carries the whitespace node's weight (280 B) instead.
  - The weight follows `set_text`, so an empty anchor that gets content is charged as content, and flipping back and forth does not add up.
  - `CASCADE_SELECTOR` is refit on wasm32: 280 B, from 430 B (x86-64).
- **New floors, same bytes.** Composed configuration (store, native Intl, `idb`, `strips`), wasm32, MB:

  | build | entities | `page_heap` before → after | peak, requested / device | at rest |
  |---|---|---|---|---|
  | real Shadow DOM (`ha-fit-shadow-dom`) | 125 | 31 → **27.5** | 26.45 / 26.73 | 26.22 |
  | real Shadow DOM | 500 | 32.5 → **28.5** | 27.53 / 27.83 | 27.15 |
  | shim (`js-web-components`) | 125 | 30.5 → **27** | 26.86 / 27.14 | 26.52 |
  | shim | 500 | 31.5 → **28** | 28.08 / 28.39 | 27.68 |

  The pass checks hold at every floor: probes, cards, states, nodes, the push and the dialog; refused 0, problems 0.
- **Against the P4's 29.6 MB free.** `page_heap` does not hold the strip cache (1.19 MB here) or the engine's fixed part. The fixed part is 0.40 MB measured for an empty page; the design allows 2 MB for it (docs/m1/truncate.md).
  - Floor + strips + measured fixed part: 29.1 MB at 125 entities and 30.1 at 500 (Shadow DOM), against device peaks of 26.73 and 27.83.
  - With the design's 2 MB fixed part: 30.7 and 31.7 MB.
  - So the configured budget fits at 125 entities only if the fixed part is taken as measured. The bytes fit at both sizes.

## What is left between `page_heap` and the peak

At the Shadow DOM floor, 125 entities, with the ledger at its largest: the budget is 27.50 MB, the peak 26.45 MB.

| term | MB | kind |
|---|---|---|
| JS slack (`js_slack`) | 1.00 | deliberate: the collector's pacing margin and the stop rule |
| two copies of the longest string that crossed the facade | 0.06 | deliberate |
| room left by the search's 0.5 MB step | 0.29 | granularity |
| page side charged above its bytes | about 1.5 | over-estimate (below) |
| strip cache and fixed part, not charged at all | −1.6 | under the budget's scope by design |

The page side is 8.1 MB charged against about 6.6 MB measured:
- charged: layout 4.52, script charge 2.86, and wrappers 0.70 on the meter;
- the layout weights are bounds fit on parsed pages;
- script-built boxes, written attributes (charged twice) and constructed sheets cost less than charged (template clones: 1.7 times their bytes).

These margins are what keeps text-heavy and parsed pages from under-counting, so they stay.

Not the cause:
- **The strip cache** is not charged at its maximum. It is not in `page_heap` at all.
- **The JS meter's chunks.** The meter counts compact-arena chunks whole, but those are bytes the allocator holds:
  - QuickJS's counter is 18.01 MB at rest against QuickJS's own 16.61 MB of `malloc`;
  - the 1.4 MB difference is free arena pages and block headers;
  - it is in the measured peak too.
- **Double counting.** The page ledger and the JS meter do not count the same bytes twice. The meter's 0.70 MB of wrappers is host memory outside QuickJS's heap.

## How it was measured

- **`ha-fit` with the ledger's terms.** `ha-fit-run` prints `ha-fit-ledger` lines (feature `alloc-tag`, `Browser::ledger_terms`).
  - They hold the terms the cut and the facade keep within `page_heap`: rules, images, layout and slab, script charge, reserves, the JS meter's bytes, slack and crossing.
  - Each is printed at the allocator's peak, at the ledger's largest total and at rest.
  - A refused write's log line now also gives the claim's terms (`alloc-tag` builds only).
- **At the old floor (31 MB, 125 entities).**
  - Charged 30.98 MB: layout 4.52, script charge 6.57, JS meter 18.78, slack 1.00, crossing 0.06, rules and note 0.05.
  - Measured at that instant: 26.12 MB live, of which 18.04 QuickJS heap and 1.19 strip cache.
  - At 30.5 MB the refused write gave the charge's split: written bytes 2.32 MB (charged twice), detached 0.67, sheets 0.85, cascade data 0.55.
  - A build with the text unit at 0 charged 2.05 MB instead of 6.57.
- **`measure page-gap <page | js corpus dir>`** (new).
  - It loads a page in the QuickJS host on the replayer.
  - It measures an empty page first (the engine's fixed part, 0.40 MB on wasm32).
  - It prints the ledger's terms against the page's live bytes at rest (after a collection), without the strip cache.
- **Synthetic pages of 8 000 script-made nodes each** (`tools/measure/page-gap-shapes.py` writes them; wasm32). Measured is the bytes outside QuickJS's heap; the charge includes the meter's wrapper bytes. MB:

  | shape | measured | charged before | charged after |
  |---|---|---|---|
  | empty text nodes in one `div` | 2.77 | 15.85 | 5.70 |
  | `' '` nodes in one `div` | 2.78 | 16.16 | 6.02 |
  | `' '` nodes under `white-space: pre` | 3.76 | 16.16 | 6.02 |
  | newline nodes under `white-space: pre` (each its own line) | 4.35 | | 6.02 |
  | `span` + empty text (4 000 each) | 4.34 | 14.78 | 9.71 |
  | `' node N'` nodes in one `div` (heap-cap's attached flood) | 9.37 | 16.80 | 16.80 |
  | `'x'` nodes in one `div` | 3.81 | 14.03 | 14.03 |
  | empty nodes filled later (`data = ' node N'`) | 9.37 | 16.80 | 16.80 |
  | `div` + `'Item N'` (4 000 each) | 10.71 | 20.04 | 20.04 |
  | template clones (2 000 of 4 nodes) | 7.57 | 12.96 | 12.96 |

  Every text shape stays charged at 1.36 times its bytes or more; the lowest are newlines under `pre`, `pre-wrap` and `pre-line`. Content-bearing text keeps the full unit: the flood of `'x'` holds 0.48 KB a node against 0.22 KB charged without the unit.
- **Corpus pages** (`page-gap`, default P4 limits, measured against charged):
  - `testpages/article.html`: 2.65 MB against 2.44;
  - `testpages/dashboard.html`: 0.86 against 0.52;
  - the J2 dashboard: 0.31 against 0.13;
  - htmx: 0.09 against 0.05.

  On these pages the ledger has no over-charge to remove, and none of them has a script text node the fix touches. The difference was the renderer's glyphs, not charged at all; the second pass below charges them.
- **Cascade data, wasm32** (`measure shadow-heap` and `page-gap` on `testpages/shadow-sheets.html` and variants of its lists):
  - The page against itself with each kind's list one shared sheet shorter differs by 214 288 B. Both have 41 lists, the same roots and the same sheets; selectors are 2 862 against 2 062. That is 268 B a selector.
  - With `CASCADE_SELECTOR` at 280 B, every variant stays charged at 1.41 to 1.48 times its bytes:
    - the page itself (41 lists);
    - 3 lists;
    - 161 one-rule lists;
    - 161 lists of the shared sheet plus one rule;
    - 157 lists of four sheets (11 030 selectors).
  - The marginal 800 selectors are charged 224 000 B against 214 288 measured.
  - `CASCADE_LIST` (2 KB) was not isolated. The 161 one-rule lists hold about 2 KB a list with their sheet, against 2 KB plus 1.1 KB charged for the sheet.
  - On HA the cascade charge falls from 0.55 to 0.40 MB.

## Second pass: the under-counts

The rule is that the budget never charges less than the bytes. The first pass left three known under-counts; measuring them turned up more, all older than this work and none specific to HA. Ratios are charged over measured on wasm32 (`measure page-gap`, live bytes at rest besides the empty page, outside QuickJS's heap); main is the build before this pass.

| shape | main | now | term |
|---|---|---|---|
| `testpages/article.html` | 0.92 | 1.30 | glyphs, longest block |
| `testpages/dashboard.html` | 0.60 | 1.07 | glyphs |
| J2 dashboard | 0.45 | 1.33 | glyphs |
| htmx | 0.25 | 1.14 | glyphs |
| the alphabet at 20 sizes | 0.06 | 1.42 | glyphs |
| one `div` of 16 KB of words | 0.43 | 1.08 | longest block |
| a `pre` of 300 log lines (11 KB) | 0.62 | 1.07 | longest block |
| 8 000 script-made nodes of 32 `x` in one `div` | 0.71 | 1.70 | longest block, long lines |
| the same of 128 `x` | 0.43 | 1.17 | long lines |
| 64 KB of `nowrap` text | 0.63 | 1.05 | long lines |
| four 64 KB lines in a `pre` | | 1.06 | long lines |
| 66 KB of words in a 200 000 px wide box | | 1.05 | long lines |
| a screen of 4 px text | | 1.01 | glyphs drawn |
| 4 200 detached `div`s | 0.73 | 1.01 | detached unit, slab spare |
| 8 000 detached `div`s with two attributes | 0.73 | 1.14 | attribute vector |

Over 130 synthetic and corpus pages none is under 1.0 now; the tightest are a single 1 KB paragraph (1.00) and the detached floods (1.01). `tools/measure/page-gap-shapes.py` writes the script-made shapes; `page-gap` also prints the split between DOM, style and layout and the renderer (`by_phase`), and the glyph count.

What each term is:
- **Glyphs** (the corpus gap). The renderer keeps every glyph it drew, per font and size, in glifo's outline cache, and the buffers of its busiest render. That was the whole difference on the corpus pages: 0.37 MB of the dashboard's 0.86, 2.1 MB for 1 240 glyphs. Charged now: 2 600 B per distinct (font, size, character) in shown text, 96 KB once, and 6 B per byte of shown text up to 256 KB for the glyphs on screen. HA's page has 187 such glyphs in 10 fonts: about 0.6 MB.
- **The longest block.** Layout keeps scratch sized to the longest block it laid out. One block holds 84 B a byte at any length from 1 KB to 256 KB, linearly, with no steps; the same bytes in 1 KB blocks 38. Charged: 48 B per byte of the longest block's text, in all its text nodes, beside `TEXT`. This replaces the old term for text over 16 KB (87 B a byte rounded up to a power of two), which missed everything under 16 KB, the case the brief called "script text in many runs".
- **Long lines.** Painting does not cull inside a line: every band a line crosses paints all its glyphs, 77 B a glyph. Charged: 80 B per byte of the 48 longest runs over 256 B without a break opportunity (by `white-space`), and a box wider than 4 096 px or `max-content` wide does not break at all.
- **Detached elements.** 460 B a node (was 428), the element's attribute vector at its real capacity (64 B a slot: 4 slots once a script adds one), and the spare slots of a slab buffer that scripts grew.

New floors, same bytes (real Shadow DOM build, composed configuration, wasm32, MB):

| entities | `page_heap` before → after | peak, requested / device | at rest |
|---|---|---|---|
| 125 | 27.5 → **28.5** | 26.46 / 26.74 | 26.24 |
| 500 | 28.5 → **29.5** | | |

On main after the lazy function bodies (#133), the same terms move the floors 26.0 → **26.5** (125 entities) and 27.0 → **28.0** (500); the cut-check changes below leave them there.

At 125 entities the layout term grows 4.52 → 5.17 MB (glyphs 0.58: 187 in 10 fonts; the longest block is 59 B) and the note's room 0.18. The pass checks hold at both floors (refused 0, problems 0); at 28.0 (125) the node check fails. The shim build was not re-searched.

Side effects:
- The cut note's room (`cost::NOTE`) holds its 32 glyphs and the raster base: about 190 KB. The scripts' room leaves it out once the note is on the page (its layout terms hold it then), and leaves out the raster base while the page shows a glyph (`cost::note_room`): the base is charged once. The glyphs stay reserved, since page CSS can restyle the note into another font.
- Tests resized with the honest charge: the `innerHTML` log test writes 200 lines, not 300 (300 hold 1.6 MB, too much for its 2 MB page with a copy), and the small page's detached flood stops at 2 048 slots, not 4 096.

### The cut check's cost

The glyph term made every cut check scan the shown text, and `find_cut` walks the page several times: the QEMU speed gate saw `cut_us` rise on text-heavy pages. Two changes:
- **One text walk per check.** `layout_text` records the text terms after each node (`TextCosts`); `find_cut` and `last_block` reuse them and walk plain. Only the block a cut lands in is walked for text again.
- **The scan saturates.** Past a font's first 16 KB of ASCII, all 94 printable characters count as its glyphs: never fewer than the text uses, at most 94 per font.

Not taken: charging from Parley's shaped runs or glifo's outline cache. The first cut runs before any layout, so there are no runs to count, and the cache holds only what was drawn, not what the next render draws.

The QEMU `cut_us` baseline was raised with the owner's approval (2026-12-05), since the honest charge costs scan time: article 2598 → 3384, links 281 → 979, textpage 6922 → 15358 (about +2, +2 and +20 ms at 400 MHz). `load_us` stays within the gate on every page, and bigpage's cut got faster (47187 → 26312).

HA's glyph weight was measured, not refit: the renderer holds 430 KB at 125 entities and 341 KB at 500 (wasm32), charged about 600 and 500 KB, about 1.7 KB a glyph. A lower weight would put `testpages/dashboard.html` under its bytes (its renderer keeps about 170 KB that is not glyphs), so 2 600 B stays.

The scripts' running charge now counts a slab buffer they grew as it grows (`DomState::note_slot`), not at the next recount: until then its spare slots were missing, and a flood refused right after a growth left the next cut check over budget (`a_flood_that_grew_the_slab_is_not_cut`).

### Collecting before a refusal

The host already did this: a write refused for room is retried once after a GC and a sweep (`table.rs`, `retrying`). Two things were missing:
- The refusal line stayed in the log, and ha-fit counts those, though the write went through. A retried write that succeeds now withdraws it (`Dom::withdraw_refusal`).
- Nothing stopped a page that catches refusals in a loop from collecting at each one. The GC now runs once per entry into scripts (the first refusal of an event, timer or script), then only once the meter has grown half a slack (`js_slack`) since the last; the sweep runs every time. Per entry, because garbage that holds DOM charge (a dropped listener cycle) frees no meter bytes. Test: 300 caught refusals of a 400 KB attribute next to a 2 MB live string collect at most twice.

The HA floor at 125 entities did not move from this (27.5 before and with the retry fix alone): at 27.0 it is the node check that fails, not a refusal.

### Not done

Script-built boxes are still charged 1.7 to 2.5 times their bytes (template clones, 8 000 attached `div`s). Done in the third pass below: the cause was the text unit, not the boxes.

Known gaps, none new with this pass:
- **Text a script writes** is charged without the layout and glyph terms until the next cut check, and the peak can fall inside the script run. Closed in the third pass below.
- **GC pacing** follows meter growth, so garbage that holds DOM charge but few JS bytes is not collected after the first GC of an entry. Pacing on the charge a collection freed would be sturdier.
- **Long-line blind spots:** flex and grid items laid out at `max-content`, `word-break: keep-all`, `::before`/`::after` content, and the font of slotted text.

## Third pass: the over-charge on script-built pages (2026-12-08)

The HA yardstick (NDEBUG, objects 40 bytes) passed at a `page_heap` of 24.5 / 25.5 MB at 125 / 500 entities against a TLSF peak of about 23.07 / 23.98 MB. What made the charge exceed the bytes, measured on wasm32 with `measure page-gap` (live bytes at rest, besides the empty page, outside QuickJS's heap; the wrappers' host bytes on both sides).

### Short answer

- **Floors (real Shadow DOM, composed configuration, names in the record, NDEBUG):** **24.5 → 24.0 MB at 125 entities, 25.5 → 24.5 MB at 500**. Every check holds at the new floors: probes, cards, states, nodes, the push and the dialog; refused 0, problems 0. (Before the review fixes below, 23.5 at 125; the anonymous blocks the review found charged cost it one step.)
- **The over-charge was the script text unit, not the boxes.** Every text node a script made carried an inline element's weight (1 610 B, 280 B for whitespace) while connected, though the layout bound already holds a text node alone in its element.
  - Built the same tree three ways, the bytes are the same: 4 000 `div`s of one word each hold 9.24 MB parsed, 9.84 MB parsed by `innerHTML`, 9.50 MB cloned from one parsed item. Only the clones were charged the unit (6.14 MB).
  - Now the unit goes with where text sits: a text node right after another text node (comments and hidden elements between do not count), whoever made it. The parse never makes such nodes; floods do. 400 B (150 B for whitespace), fitted on floods copied without their wrappers: 8 000 nodes of `x` in one element held 0.51 KB each, empty ones 0.38 KB.
  - On HA it is 64 text nodes and 473 whitespace nodes, 0.10 MB, against 0.73 MB charged before. The script charge falls from 3.03 to 2.06 MB.
- **No separate weight for script-built boxes.** It would charge the same tree differently by who made it, and the bytes do not differ. `BOX` (2 910 B) is high for boxes without text: 8 000 empty `div`s hold 1.02 KB each, parsed or built. A bound with a bare box and a weight per block of inline content was fitted: the corpus pages (`effects.html`, `form.html`, the inline-styled `div`s) hold the bare box at 2 685 B or more with the counts the walk has, which gives HA (694 boxes, 306 blocks of inline content) nothing. Not taken.
- **Wrappers keep 186 B.** Measured, the host holds 145 to 164 B a wrapper (the same detached tree with and without a wrapper per node, 1 000 to 14 000 nodes, `wa-`/`wb-` pages): the class cell (about 80 B), the entry in the host's id map and in its anchor's member list. The 186 is about the worst case: the cell (about 88 B with the allocator's rounding) and both entries just after their containers grew (a map at 7/16 load after a resize, a list after it doubles). Lowering it means charging the containers' real capacity as they grow; it would give back about 0.15 MB on HA. Recommended, not built.
- **Text a script writes is charged a bound on its layout when it is written** (`cost::WriteBound`), until the next check counts it. Without it, a 64 KB word set into a laid-out `div` was charged 0.25 MB by the facade and 11.6 MB by the check after the script (`text_a_script_writes_is_charged_its_layout_before_the_next_check`, which fails without the bound). The bound, per write:
  - the text weight and the drawn glyphs per byte that the text grew;
  - the longest block's growth, as the most any one block grew since the check (net of the text that left it), so many small writes to many blocks are not added up;
  - the long lines the text makes with the runs of text next to it (its own runs over 256 B, and its first and last runs with its neighbours'), once per node;
  - the glyphs its font has not shown, against the glyphs the check counted (and the raster base if the page showed none).
  Text in `script`, `style`, `template` and the like is not bounded; text under `display: none` is, since the [fourth pass](#text-fields-and-the-write-bounds-holes-2026-12-08). A recount (`settle`) resets the bound and bounds the subtrees that have no styles yet.
  - **What it does not see:** a font or `white-space` that an element's own styles give it before its first style pass (the bound takes its nearest styled ancestor's), and runs that continue across an inline element (an element counts as a break). Both are counted at the next check.
  - **Only text:** elements a script inserts are still charged 460 B each until the check counts their weights (2 910 B a box, 5 610 B a text field), as on main.
  - A write the room refuses leaves the bound charging its glyphs and lines again when it is retried (`a_refused_text_write_is_bounded_again_when_retried`).
  - No byte overshoot was measured for this gap: the text's layout is built only after the check, which cuts the page if it does not fit. What the bound changes is who gives way: the script's write is refused instead of the page losing content.
- **Under-counts the wider sweep found on main, fixed here:** text fields (8 000 `input`s 0.55), `::before`/`::after` (0.92) and list items (`details` 0.96). An editor weight (2 700 B beside the box), `PSEUDO` 980 → 1 260 B and a list-item weight (400 B). HA has no text field and 11 pseudos.

### The sweep

300 pages, all in `tools/measure/page-gap-shapes.py` (the first pass's 8 000-node shapes; the same trees parsed, built by `innerHTML` and by clones, `pb-`/`sb-`/`sbt-`/`sbd-`; trees in shadow roots, `sh-`; text shapes and font sizes, `tx-`; text written after the first layout, `uw-`; wrappers, `wa-`/`wb-`; runs of text Blitz wraps in anonymous blocks, `an-`), `tools/measure/ledger_fit.py gen`, `testpages/*.html` and the J2 corpus. `page-gap` now lifts the scripts' time budgets (they count wall time; a loaded host interrupted half the script-built shapes) and prints the walk's counts. The original second-pass list of 130 pages was not kept; this sweep holds the shapes that list names, and more.

- **The lowest ratio is 0.61** (4 px text, below), and 10 pages are under 1.00, each as on main or higher. **No page is below the lower of 1.00 and its ratio on main.** The tightest of the others, charged over measured at rest:

  | page | main | now |
  |---|---|---|
  | `testpages/effects.html` | 1.00 | 1.00 |
  | 8 300 detached `div`s | 1.01 | 1.01 |
  | 2 000 `details` cloned by a script (`sbt-details`) | 1.42 | 1.01 |
  | 4 200 detached `div`s | 1.01 | 1.01 |
  | 1 000 `details` parsed (`gen-details-1000`) | 0.96 | 1.02 |
  | 2 000 `p` with `::before` and `::after` | 0.92 | 1.02 |
  | 8 000 `p` with both, parsed / by `innerHTML` / cloned | 0.93 / 0.94 / 1.20 | 1.03 |
  | 8 000 `input`s, parsed / made by calls | 0.55 / 0.55 | 1.06 / 1.03 |

- **Below 1.00 on main and now, not changed here:** text in small fonts (`tx-px4-*` 0.61 to 0.88, `tx-px8-*` 0.89 and 0.91, `tx-px14-1k` 0.92, `tx-tiny` 0.62; the second pass had a full screen of 4 px text at 1.01, and with less text the renderer's share is larger): the renderer's buffers grow with the glyphs a band holds and follow no per-glyph or per-size line; `testpages/scroll.html` 0.68 (inline styles and fixed boxes); 6 000 CSS rules over 200 paragraphs 0.88; `testpages/form.html` 0.94 → 0.98. (1 500 hidden subtrees of text, 0.88 on main, are 1.03 now.) Fixing them raises the charge (rules and hidden text on HA), so they are left as reported.
- **Script-built shapes, main → now:** template clones 2.02 → 1.58, `div` + text by clones 2.02 → 1.40, cards in shadow roots from a template 1.93 → 1.63, the flood of `x` 3.99 → 1.68, of ` node N` 2.26 → 1.32. Floods of long runs (64 to 256 B, 8 000 nodes) are now refused before the page is cut, not cut after.
- **J2 corpus:** `bench` peaks and ends are byte-identical (dashboard 272 001 B, Tasmota 352 797, ESPHome 272 627, htmx 781 167), no errors; `page-gap` ratios dashboard 1.33 → 1.24, htmx 1.13 → 1.15, petite-vue 1.46 → 1.48.

### HA

Composed configuration, names in the record on, NDEBUG; the search in 0.5 MB steps (`measure ha-fit --jobs 4`), the checks equal the uncapped run's (nodes 5 996 / 6 170). MB:

| entities | floor `page_heap` | peak, requested / device, at the floor | at rest | at the ledger's largest: layout / script charge / total, against live |
|---|---|---|---|---|
| 125, main | 24.5 | 22.59 / 22.87 | 22.37 | 5.17 / 3.03 / 24.35, against 22.27 |
| 125, first push | 23.5 | 22.51 / 22.79 | 22.32 | 5.27 / 2.06 / 23.44, against 22.37 |
| 125, now | **24.0** | 22.53 / 22.81 | 22.30 | 4.48 / 1.76 / 23.81, against 21.54 |
| 500, main | 25.5 | 23.50 / 23.79 | 23.07 | 5.28 / 2.98 / 25.10, against 23.22 |
| 500, first push | 24.5 | 23.43 / 23.73 | 23.01 | 5.34 / 2.08 / 24.26, against 23.16 |
| 500, now | **24.5** | 23.42 / 23.71 | 23.01 | 5.62 / 2.08 / 24.54, against 23.15 |

- The layout term grows 0.10 / 0.06 MB (text after text; HA has no text field and no list item, and 11 / 22 pseudos), the script charge falls 0.97 / 0.90 MB (the units of the 2 153 / 2 040 text nodes scripts made, 101 / 55 of them with content). Constructed sheets 0.85 MB and cascade data 0.40 MB are the rest of it.
- **What is left.** The total holds the JS slack (1.00 MB), two copies of the longest string that crossed the facade (0.06) and the note's room (0.09), deliberately; the live bytes hold the strips (1.19) and the engine's fixed part (0.40), which the total leaves out. The page side is still charged about 1.5 MB above its bytes at 125 entities (layout, script charge and rules 7.37 MB against about 5.9 measured). Most of it is boxes without text (`BOX`), constructed sheets at `RULE_COST` a selector, and whitespace text nodes; the corpus pages keep those weights where they are.
- The write bound refuses no write of HA's at the new floors: its text is short, in blocks that grow little, and mostly in fonts already shown.

### The cut check's cost

The text walks now know which text comes right after text. A first version looked each child up once more to find out, and the QEMU speed gate saw textpage's `cut_us` at 18 311 against the 15 358 baseline (+19 %). Now a text node or comment marks the next item on the walk's stack, which is its next sibling (it has no children of its own), and the element checks compare atoms. Cross-p4, QEMU instruction counts, `cut_us` against main at the same base (`be69bce`), with the review fixes (anonymous blocks counted in the text walk): textpage 15 357 → 13 872, article 3 384 → 3 328, links 980 → 903, bigpage 26 313 → 26 075, dashboard 341 → 314, effects 122 → 115; `load_us` within 2 % of main on every page. The facade's bound runs on script writes, not in the check.

### Review fixes

An independent review of the first push found the text-next-to-text rule blind to Blitz's anonymous blocks, and three smaller faults. Fixed:
- **Anonymous blocks** (`ANON_BLOCK`, 3 000 B). Blitz wraps each run of text in a flex or grid container, and each run of inline content in a block container that has a block-level child, in an anonymous block of its own (a node, an anonymous style, a text layout), and a `display: none` child ends a run there. The first push charged such runs nothing, and parsed pages were under on main too: 2 666 runs between hidden `span`s with a `div` after them 0.36 (main) → 1.31, in a flex container 0.36 → 1.30; script-made, between empty `div`s, 1.37 → 1.72. Measured 2.1 to 2.5 KB a run on wasm32. The walk counts the runs per block; the facade charges a bound when text joins a flex container or one with a block-level child, and when an element joins one whose runs it would wrap.
- **Hidden elements do not part text** in an inline layout (the runs stay separate nodes): text on both sides of one is text after text. An element that is itself `display: none` has computed styles, which `HIDDEN` did not hold: 900 B more (`HIDDEN_STYLED`). `gen-hidden-500` 0.88 → 1.03.
- **`set_text` on an element is all or nothing again:** the new text's charge finds room beside the children before they go; a 64 KB word that does not fit a 4 MB page leaves the element as it was (`set_text_on_an_element_that_does_not_fit_leaves_its_children`).
- **A refused write no longer inflates the bound:** `forget` clears the blocks' growth too, and the bound's arithmetic saturates (a 64 KB write refused 12 times fits once JS lets go, `a_refused_text_write_is_bounded_again_when_retried`).
- A recount during a parse's room check is taken when it is no higher than the running count plus the parse it is checking.
- The `innerHTML` log test stays at 140 lines: with `shadow-dom` (as CI runs it) 200 lines are refused 33 times on the 2 MB page, the old copy being laid out beside the new one's bound; without it 200 pass.

Not fixed here (rule-1 debt, next): text fields' values and placeholders are not charged; the write bound does not see a hidden element shown after the write, connected text moved into another block, text a removal subtracts from the wrong block, or fragment siblings joining into one long line (all four and the fields fixed since, [below](#text-fields-and-the-write-bounds-holes-2026-12-08)); a style change that makes a container flex is seen only at the check; the 10 pages under 1.00 above.

### Side effects

- `a_log_grown_by_inner_html_in_one_call_is_charged_as_written_at_once` writes 140 lines, not 200 (see above).
- `an_attached_text_flood_is_refused_before_its_layout_passes_the_budget` (was `..._and_its_cut_gives_the_charge_back`): the flood is refused before the check would have to cut it.
- A recount during a parse's room check counts the parsed nodes, which are in the tree already; the parse no longer adds them a second time.

## Two layers: the estimate and the measured bytes (2026-12-08)

Three passes each claimed "never below the bytes" and were refuted by new shapes. The owner decided to add a second net on measured bytes (ADR 0026). The estimate stays the first layer and the predictor; the measured check catches what it misses.

### The two layers

- **The estimate** (`cost/`, the facade's charges): what the next layout will add, from counts. It sets where a page is cut and what a script write may take, deterministically. Its known gaps stay listed here and are still worth closing.
- **The measured bytes**: superseded by [ADR 0030](../adr/0030-measured-check-on-the-engines-own-bytes.md) (design: [measured-redesign.md](measured-redesign.md)). The reading is `Config::heap`, the engine's own Rust bytes from a counting allocator, not ESP-IDF's total; the page's bytes are that reading less what holders report, less the base taken when the document started; `under` is what they hold beyond what the estimate made, rises only at a settled reading, and comes off the cut's budget and the scripts' room; a paint waits while the page and its own peak do not fit; the board's alarm (`Config::heap_alarm`) and `Limits::connection_bytes` cover what the count cannot see. Checked before each layout, after it, before each script call and before each paint. The text below is ADR 0026's, kept as history: its `cut_at` rule and its "other tasks' bytes count as the page's" gap are gone.
  - before each layout: the page's bytes, plus what the estimate says this layout adds to what it charged, plus headroom, within `page_heap`;
  - right after each layout, before anything is painted;
  - before each script call, as a bound on the scripts' room.
  Over the line, the page is cut as the estimate's cut does (block boundary, the note; live JS collected first); after a check that finds the page over, cut or not, a later one took only what the page's level grew past where that check left it (ADR 0026's `cut_at`; replaced by `under`).
- **Headroom:** 256 KB, or what the latest layout added beyond its estimate (or half the one before), whichever is more. Images decoded meanwhile do not count. (ADR 0030: the paint's headroom is the recent renders' peak above their start and end.)
- **Cost:** one heap reading per check (ADR 0030: relaxed atomic counters in the allocator).

### What it does not close

- **One step.** The bytes are seen once a step has made them. A 64 KB text field value (not charged by the estimate then; it is [since](#text-fields-and-the-write-bounds-holes-2026-12-08)) holds 5.3 MB after its layout and 5.0 MB more after its first paint, charged 0.12 MB (wasm32, `measure page-gap`): the check cuts it after the layout, before the paint, but the layout must still fit the 1 MB margin outside `page_heap`. A 256 KB value would be about 21 MB in one layout.
- **Paint's passing peak (covered).** Painting a band does not cull inside a line, and its buffers are freed after the band: eight script-made fields of 16 KB each held 8.6 MB after their paint but peaked at 17.5 MB inside one render (wasm32). No reading before or after the render sees that peak. Covered since (2026-12-28, ADR 0030 amendment): the long-line and text-field weights charge 7.61 MB against a page peak of 5.37 MB, and the render peaks 17 KB above its start and end; page-gap shape `fv-eight16k`.
- Bytes other tasks allocate (Wi-Fi, TLS) count as the page's on the device: the measured check may cut a page a little earlier there than on the host.

### Shown

- `crates/embedded-browser-js/tests/measured_cap.rs`: a page adds 400 text fields with 4 KB values (about 0.2 MB of layout each, charged about 14 KB; since the fields are charged, 400 paragraphs whose `::before` holds 4 KB) under a hard cap of the live bytes, the strip cache, a 6 MB `page_heap` and 2 MB. Without the hook the allocation failure aborts the test process; with it the page's growth is refused or cut and the heap levels at 9.7 MB under the 13.4 MB cap.
- `crates/embedded-browser/src/measured_tests.rs`: the check's decisions with a scripted reading.

### What it changes on the measured pages

- **HA (composed configuration, real Shadow DOM, NDEBUG, `ha-fit` with the reading wired in):** the floors stay **24.0 MB (125 entities) and 24.5 MB (500)**, with the same bytes as before: 22.53 / 22.81 MB at the peak (requested / device) and 22.30 at rest at 125; 23.42 / 23.71 and 23.01 at 500. Checks as before (nodes 5 996 / 6 170, refused 0, problems 0). The check never trips there: at 23.0 MB the page is refused by the estimate, as on main, with no "by measurement" line.
- **Hung runs below the floor are not new.** Some failing caps (22.0 to 23.5 MB at 125 entities) run past `ha-fit`'s 15 minutes on a loaded host. Main does the same at 22.5 and 23.5 MB, side by side with this branch (30-minute limit); at 23.0 MB both end in about two minutes with the same 4 566 nodes and refusals. Explained and fixed since: see [Starved pages that animate](#starved-pages-that-animate-2026-12-08).
- **heap-cap (caps 12 / 18 MB, S3 4 MB):** every page passes, as on main. Pages that hold about their whole budget in real bytes lose a little: `bigpage` on the P4 shows 634 of 640 KB (engine heap 8.95 to 9.02 MB: the cut and its layout), `heap-cap-pre` 92 of 93 KB; on the S3 `heap-cap-pre` 15 of 17 KB and `heap-cap-prose` 20 of 24 KB (engine heap 2.09 to 1.90 and 1.70 to 1.54 MB). Everything else is the same within 0.02 MB.

### The gate on the estimate

`tools/measure/page-gap-gate.py` (CI job `page-gap`, two shards, then `page-gap-check`) runs the sweep above on wasm32 with the P4's script features and fails when a page's ratio of charged to measured bytes drops below the lower of 1.00 and its recorded ratio (`tools/measure/page-gap-ratios.tsv`, 0.005 slack), when its status changes (ok, CUT, REFUSED, ERR), or when it is missing. The 10 pages under 1.00 are listed there as `under` with their ratios. A full sweep takes about 40 CPU-minutes (217 s at 12 jobs here; 23 minutes measured in a container held to 4 CPUs), so it runs in two shards; each shard also builds the wasm. The 8 Shadow DOM pages measure (status ok) since the gate builds with the P4's script features (`device-js`). `page-gap` now serves the corpus pages' fetched scripts (`testpages/fetched/<name>/`) as the J2 bench does: before, Tasmota and ESPHome were measured without their main script (an HTTP 404, recorded as ERR).

## Starved pages that animate (2026-12-08)

The HA yardstick just below its floor (22.5 and 23.0 MB at 125 entities) ran 7 minutes alone and 15 to 30 with `--jobs 4` on a loaded host, against seconds above it. It was not a loop of retries, collections or cuts, and the run did end: the same result line, cut twice, one collection, the refused writes all in the first seconds.

- **What ran:** the starved page keeps HA's loading spinner, a CSS animation, for the rest of the scenario. The engine kept `dirty` set while a document animates, so every tick restyled, ran the cut check's walk and laid out again, at the same clock as the tick before, and twice per tick (the tick's resolve and the one after the scripts). `ha-fit` steps a busy page in 16 ms frames of 8 ticks: the 190 s scenario was about 95 000 ticks of two full walks each. A device ticking a spinning page resolved it at every tick the same way.
- **The fix:** an animating document is resolved once per frame, 16 ms of clock after its last resolve (`Engine::animating`, `resolved_at`, `FRAME_MS`; a clock that goes back starts a new frame). A device's clock moves at every tick, so it gains too: a board ticking faster than 60 Hz no longer restyles, checks and lays out an animating page at every tick. It still counts as busy (`is_idle`), and prefetch still waits for it as before. Test: `an_animating_page_is_resolved_once_per_frame` (8 ticks at one time resolved 8 times; now none, then one per 16 ms of a clock that moves by 1 ms a tick). The cross-p4 speed suite has no page that animates for good (`effects.html` only on press), so it shows no change.
- **On HA (wasm32, composed configuration, 125 entities):** 22.5 MB 404 → 42 s, 23.0 MB 420 → 43 s, with the same nodes (2 284 and 2 619) and checks; 22.0 and 23.5 MB, which do not animate at the end, 6 to 9 s as before. What is left per frame is one resolve with a full cut-check walk: `ha-fit` never paints, so the full redraw a cut asks for stays pending and every check walks.
- **Floors do not move.** With names in the record (`ha-fit-record-atoms`, the configuration of the floors above), main at `a6436bf` and this branch pass at 24.0 MB (125 entities) and 24.5 MB (500) and fail one step below, with the same nodes. Without it, both search to 24.5 and 25.5 MB (clean boundaries); the searches took 229 and 201 s here against 955 and 861 s on main.
- **Starved caps, eight runs at once** (names in the record, 125 entities, 20.5 to 24.0 MB): the longest took 56 s.

## Text fields and the write bound's holes (2026-12-08)

The estimate's known under-counts from the third pass's review (roadmap `eng-defect-field-values-uncounted`), each with a test that fails on main.

### Text fields

A text field's editor lays out its value and its placeholder apart from the tree, and paints each whole: on wasm32 a 64 KB value held 10.31 MB and was charged 0.012 MB, a 64 KB placeholder the same, a textarea's 64 KB of words 10.7 MB. Blitz lays a value out as soon as `value` is set, inside the script's call, so the measured check sees it only after that step: a 256 KB value is about 21 MB at once.

- **Charged now** (`cost::editor_texts`): each field's value (the editor's text once it has one; before, the `value` attribute or a textarea's text) and its placeholder count as text in a block of their own, painted as one line (`Wrap::No`): the text weight, the drawn glyphs, the longest block, long lines and glyphs, about 175 B a byte. A textarea's children are its initial value and are not laid out, so they no longer count as text of their own.
- **At the write:** a connected field's `value`, `placeholder`, or a `type` that makes it a text field is bounded (`WriteBound::field`) and refused when it does not fit, before Blitz lays it out.
- **Typing:** text typed into the focused field is bounded the same way before the editor takes it, for what it adds to the field's line (not the line again), and held beside the scripts' room until a check counts the field: at most one check per 16 ms of clock for typing alone, so a burst of keystrokes walks the page once a frame. Typing that does not fit is refused (logged, the field unchanged) after a recount and a collection, as a script's write is; a refusal leaves the bound as it was, and Backspace or Delete in a field gets it counted again, so typing goes on once there is room. A password's bullet counts as a glyph. Removing an `input`'s `type` (which makes it a text field) is bounded too.
- Tests: `a_text_fields_value_and_placeholder_are_charged_for_their_layout` (0 B on main above an empty field, now more than 2 MB for 16 KB, parsed and set by scripts, with no rise at the check), `typing_into_a_text_field_is_charged_and_refused_past_the_budget`, `typing_at_the_limit_recovers_after_a_delete`, `a_keystroke_in_a_long_field_is_charged_what_it_adds`.

### The write bound's holes

Measured as the check's count over what the facade held after the script (`Engine::ledger_rises`) on main, in the test for each:

| hole | uncharged on main | test |
|---|---|---|
| text written into a `display: none` element, then shown | 11.3 MB | `text_written_while_hidden_is_bounded_before_it_is_shown` |
| connected text moved into another block | 1.6 MB | `connected_text_moved_into_another_block_is_bounded` |
| a removal taking hidden and nested text off the parent's block, then a write | 1.1 MB | `removing_text_takes_off_only_what_sat_in_the_block` |
| a fragment's text nodes joining into one long line | 1.0 MB | `a_fragments_text_nodes_are_bounded_as_one_line` |

- **Hidden text is bounded as if shown:** a style change can show it before the next check, and nothing at that change charges it. A hidden element counts as a block of its own. The bound lasts until the next check, which counts only what is shown.
- **Moves:** connected text that moves leaves its block (`WriteBound::remove`) and joins the new one, without its text weight (counted already); its styled boxes and hidden elements take their blocks along. Long lines are charged once per text node per check, so a reorder moved back and forth 100 times is never refused (`connected_text_moved_back_and_forth_is_bounded_once`).
- **Removals** take off only the text that sat in the parent's block: not text in boxes or hidden elements of their own, nor text the UA sheet hides.
- **Fragments:** each node is bounded between the siblings it will have, the fragment's other nodes included.
- **Text written into a field** (a textarea's text) is bounded as the field's, on one line.
- **Still open:** hidden text that a check passed over and a script then moves into a shown block is bounded as connected text that moves (its block's growth, long lines, glyphs) without its text weight and drawn glyphs, 47 B a byte, which the next check counts before its layout. A placeholder is bounded in its field's font, not its `::placeholder` style's (a different font there is counted at the next check, before its layout). Text that sits hidden through a check and is shown by a later style change is charged at the next check, before its layout, as a late stylesheet is (no byte overshoot; the scripts' room holds it until then).

### The sweep and the gate

`tools/measure/page-gap-shapes.py` adds the field shapes (`fv-`: a 64 KB value, placeholder and textarea parsed, a value set after the first layout, 400 fields of 4 KB) and the holes (`wh-`). Charged over measured at rest, wasm32, device-js build: `fv-value64k` 1.07, `fv-placeholder64k` 1.07, `fv-textarea64k` 1.04, `fv-set64k` 1.08, `fv-fields400` refused (as the estimate now should); `wh-hidden` 2.08, `wh-fragment` 2.07, `wh-move` 1.61, `wh-remove` 1.11 (the `wh-` pages measure at rest, after the check; the holes are in the charge between). No page of the 300 recorded fell below the lower of 1.00 and its ratio; field pages rose (`pb-input` 1.06 → 1.11, `sb-input` 1.06 → 1.10, `sbd-input` 1.03 → 1.07, `testpages/form.html` 0.98 → 1.00), and nothing else moved by more than 0.04. `tools/measure/page-gap-ratios.tsv` is re-recorded from this sweep (309 pages).

**HA floors do not move** (composed configuration, real Shadow DOM, NDEBUG): with names in the record (`ha-fit-record-atoms`, the configuration of the floors above) main at `a6436bf` and this branch pass at 24.0 MB (125 entities) and 24.5 MB (500) and fail one step below; without it both search to 24.5 and 25.5 MB (clean boundaries). HA has no text field; the hidden and moved text it writes is bounded until the next check and refuses nothing at the floors.

`measured_cap.rs` used text fields as the shape the estimate misses; it now adds paragraphs whose `::before` holds 4 KB, which the estimate charges a pseudo's weight.


## Review fixes of the measured check (2026-12-09)

A review of the two passes above found the measured check leaking with a reading that moves (ADR 0026, amendment of 2026-12-09). Each fix kept has a test that fails on main (`measured_tests.rs`, `script_tests.rs`):

| finding | fix | test |
|---|---|---|
| after a measured cut, the growth taken left out the layout to come: a section shown later (a late stylesheet, `:hover`, `<details>`) was laid out past the budget | `cut_at` is the page's level (bytes plus the layout to come); the growth past it counts the layout before it is made | `a_section_shown_after_a_measured_cut_is_checked_before_its_layout` |
| over with nothing to cut: every resolve walked the tree twice and redrew the page whole | the check notes the level when it cuts nothing; only a cut asks for a full redraw | `an_overshoot_no_cut_can_take_is_checked_once` |
| the recount before a refused keystroke was a no-op (typing changes no script count), and each refusal collected | the recount runs when a field changed since the last count, and takes the typed text; the collection is paced as a refused script write's (again only once the JS heap has grown half a slack) | `a_typing_burst_after_a_delete_is_recounted_before_it_is_refused`, `refused_keystrokes_do_not_collect_at_each` (50 collections for 50 refusals before) |
| a check that waited for a collection dropped the typed text's charge | consumed only by a pass that charges | `typed_text_stays_charged_through_a_check_that_waits_for_a_collection` |
| each keystroke cloned the whole write bound | `WriteBound::field_if` saves only what the field's bound touches | the typing tests above and of the previous section |

Not changed: the review also had a navigation build the new renderer before dropping the old one; `start_document` drops it first already (`self.renderer = None` with the old document).

Not done here, left to a redesign: a cut after a layout that frees its own nodes still lets the next round take the whole overshoot, and the scripts' room still loses the whole overshoot until the next page.

**HA floors do not move** (composed configuration, real Shadow DOM, NDEBUG, names in the record; measured with these fixes and two since withdrawn, at d2e801b, and the check never trips there): 24.0 MB at 125 entities and 24.5 MB at 500, failing one step below (clean boundaries), with the same bytes as before within 0.03 MB (22.56 / 22.84 MB at the peak, requested / device, and 22.31 at rest at 125; 23.39 / 23.68 and 23.00 at 500), nodes 5 996 / 6 170, refused 0, problems 0, and no "by measurement" line.

## Style sheets against their bytes (2026-12-31)

Roadmap `js-shadow-ledger-refit`. Page sheets were charged 790 B per `{` (`RULE_COST`) and constructed sheets 790 B per selector, both fit on `gen-css` pages long ago. Measured on wasm32 (`measure page-gap`, the same 200 paragraphs beside each sheet, the difference with and without it; constructed sheets with the CSS text in both arms), neither tracked the bytes.

### What a sheet holds

| part | measured | main charged |
|---|---|---|
| a parsed sheet's rules | 340 B a rule of one short declaration to 1 100 B a rule of 12; Wikipedia 790 B a rule, bigpage 893, Home Assistant's 53 sheets 911 | per `{` or per selector, 790 |
| per declaration | a block keeps 4 slots, then doubles, at 32 B a slot: a shorthand expands to its longhands (`border` 12) | none |
| cascade data per selector | 110 to 170 B (class selectors; the hash maps' load), 255 (attribute selectors), 104 to 142 on real sheets, 117 on Home Assistant's lists | in the 790 (page sheets), 280 (shadow lists) |
| cascade data per shadow sheet list | 2.15 KB with one selector (200 lists of a one-rule sheet), 2.1 KB on Home Assistant's 39 lists | 2 KB |
| an inline sheet's text node | 1.0 to 1.9 B a byte | none |
| an empty constructed sheet | 309 B | 320 |

So main under-charged real page sheets (Wikipedia's inline 0.65 times its bytes, linked 0.79; bigpage's inline sheet 0.71; Home Assistant's CSS as a page sheet 0.75; `gen-css-6000-200` 0.76) and over-charged short synthetic constructed sheets (2 to 7 times), while Home Assistant's own constructed sheets were charged about their bytes (0.98: their rules are long, with many custom properties and `var()`s).

### The weights

One count of a sheet's text (`cost::css_counts`: rules, selectors, declarations) prices every kind:
- **The sheet:** 210 B a rule, 25 a selector, 170 a declaration, 2 a byte (a long value, such as a data URL, keeps its text). Constructed sheets add `SHEET` (320).
- **Cascade data:** in the document for a page sheet, 185 B a selector without an attribute selector (171 measured at most: a class selector at a hash map's low load; 102 to 149 on real sheets) and 260 with one (255 measured), plus 2 KB a sheet (`PAGE_SHEET`); per distinct list of a shadow root `CASCADE_SELECTOR`, 260 B a selector (from 280; the fork's count does not tell attribute selectors apart), plus `CASCADE_LIST`, 2 KB, as isolated above.
- **Custom properties:** 24 B more each (Home Assistant's theme styles, 650 of them, held 4 % more than the other weights charged, linked).
- **Inline `<style>`:** 2 B a byte for its text node.
- CSSOM-inserted rules: a page sheet's share for the rule's text.
- While parsing, the parser's counts give a bound (one selector and declaration a rule, `style_rules` and `style_bytes`); once the parse is done the document's `<style>` texts are counted in its place, so the fork needs no change.

Upper bounds over the synthetic sheets (1 to 8 selectors a rule, 1 to 12 declarations, class, attribute, compound and type selectors, shorthands, custom properties and `var()`) and real ones (three Wikipedia sheets, Bootstrap, Servo's, GitHub's Markdown sheet, glyphicons' data URL, bigpage's, Home Assistant's sheets and theme styles): real sheets are charged 1.0 to 1.35 times their bytes (the sheet alone), the page sheets with their cascade data 1.2 to 1.6; synthetic sheets of short longhand declarations up to 3.6 times (a declaration's weight is set by real ones, whose shorthands expand). A second term on bytes alone (7 B a byte, set by `var()`-dense rules) would charge Wikipedia's sheets 1.95 times.

### Gates

- **page-gap:** no page went below 1.0 or below main. Pages with sheets rise: `gen-css-6000-200` 0.882 → 1.569 (was under), `gen-css-2000-500` 1.078 → 1.381, `gen-css-4000-1000` 1.088 → 1.395, bigpage 1.182 → 1.320, `testpages/form.html` 0.996 → 1.036 (was under), other corpus pages by 0.01 to 0.03. The sweep has the sheet shapes now (`css-`: inline, linked, constructed and adopted, and 200 shadow lists).
- **Home Assistant:** the floors do not move (24.5 MB at 125 entities, 25.5 at 500, reference ok): constructed sheets 0.85 → 0.91 MB charged, cascade data 0.40 → 0.38.

### Known gaps

- **Closed: `<style>`s a script fills**, in the page or in a shadow tree, were charged their text only (Home Assistant's theme styles: 0.27 MB held, 0.02 MB charged; on the S3 tier a script that filled a `<style>` with bigpage's 201 KB of CSS peaked at 5.70 MB against 2.5 MB). Blitz parses a `<style>`'s sheet when its text changes or it is built (a clone, a parse), connected or not, and keeps it while the element lives. So the facade charges the sheet at the write (`dom/styles.rs`): its text, a text child or that child's data, a fragment of text, `innerHTML` (not into a template's inert content), a clone, or a `<style>` that moves (priced where it goes), refused past the room as `replaceSync` is; a removed text child gives its share back at once. The sheet is charged without its text, which is charged as all text a script writes is. In a shadow tree one sheet per distinct text, as the engine shares it, and per `<style>` what its root holds beside the shared sheet (2 KB and 32 B a selector: 300 roots with the same `<style>` held 3.1 KB a root more for 50 selectors, 7.0 KB for 200, 23.3 KB for 800; page-gap row `css-shadow-same`). A parsed `<style>` is seeded with the parse's charge, so moving it charges nothing again. A `<style>` element's own share is 640 B (`STYLE_SHEET`; 1 000 script-made `<style>`s held 0.60 KB each empty, 1.56 KB with one rule), not a linked sheet's 2 KB, so a library that makes one `<style>` per rule is not starved. The charge is part of the scripts' (`DomState::charge`) and follows the element: a removed `<style>` keeps it while the element lives, and the recount after it is freed gives it back.
- `CSS_RESERVE` rises 1.25 → 2 MB: Wikipedia's sheets are charged about 1.85 MB now, and a linked sheet past the room is refused whole (an unstyled page). Pages with a `<link>` parse 0.75 MB less while it is out; no gate page has one.

## Shadow roots and detached text (2027-01-01)

Roadmap `js-ha-overcharge-refit`. Home Assistant's floors sat 0.3 to 0.5 MB above its bytes after the sheet refit; the terms below were the over-charged ones. Measured on wasm32 (`measure page-gap`, a page with N hosts each holding one element, against the same element as the host's light child, counts either side of a slab doubling; `tools/measure/page-gap-shapes.py` carries the shapes). `measure page-gap` now prints the ledger's terms by name and what `hidden` counts, by kind.

### A shadow root

| | measured | charged before | charged now |
|---|---|---|---|
| a root with one element, beside the element as a light child | 793 B with an adopted shared sheet, 729 to 732 B with none (the node slot's 144 B slab doubling is in it) | 1 787 B (`HIDDEN` 380 + `ROOT_WEIGHT` 1 364 + 43) | about 890 B (`ROOT_WEIGHT` 468) |

`ROOT_WEIGHT` was its own data plus 1 024 B for cascade data; that data is charged per distinct sheet list (`cascade_cost`) since the sheet refit, so the 1 024 charged it twice. Now +128 B. A root with a sheet list of its own (`rootl`, `rootsl`) is still above its bytes: 1.5 to 1.8 times.

### Detached text and comments

A detached node was charged `detached_unit` (`HIDDEN` + 80 = 460 B), an element's. A text or comment node has no element data: 8 300 detached comments of 15 B held 544 to 555 B each beside the text charge, text nodes of 3 B 499 to 508 B, against a detached `div` at 774 to 786 B (charged 783 to 790). `DETACHED_LEAF`, 240 B, prices the text and comment kinds (`cost::script::unit_of`), the text beside it per byte as before. Charged now about 570 to 600 B for a node of these sizes against 813 to 820: `syn-dcmt` falls from 1.49 to 1.09 and `syn-dtxt` from 1.58 to 1.14 (8 300 nodes); `syn-tplcache` (1 000 template fragments of markers, whitespace and elements) is 1.06.

### What stays under-counted

The hidden term charges `HIDDEN`, 380 B, for every node a hidden subtree holds. Measured:

| hidden node | measured | charged |
|---|---|---|
| a comment, or a comment a script made | 343 to 351 B | 380 |
| a text node below a hidden element | 487 to 496 B | 380 |
| a hidden element (`display: none` itself, or below one) | 575 to 584 B | 380 |
| an element shown, laid out, then hidden by a script | about 1.72 KB | 380 |

The last two are under-counts of 1.5 to 4.5 times. They are accepted as covered by the measured check (ADR 0030, amendment 2027-01-01): the check prices what the page holds, so a page of them is refused or cut at `page_heap` whatever the estimate said, with a cost in the order of reflows rather than in a crash. `crates/embedded-browser-js/tests/measured_hidden.rs` is the guard: it shows then hides rows under a hard cap and requires that the page stays within `page_heap` and the fixed part. The estimate stays tight where it is the only check: the time before the first measured point.

### Gates

- **page-gap:** no page below 1.0 or below its floor in the gate's file; the new shapes are recorded: `sh-root-*` 1.58 to 1.59 (from about 1.88 on main's weights), `sh-rootn-*` 1.61 to 1.62 (from 1.93), `syn-dcmt-*` 1.09, `syn-dtxt-*` 1.14, `syn-tplcache` 1.06. 96 pages that main over-charged fall (up to 0.24: `sbd-style` 1.85 to 1.61, `an-hidden` 1.53 to 1.38, `sh-nested` 1.93 to 1.79); the lowest ratios are the rows already recorded as under (`tx-*`, `scroll`). Only the new rows were added to the ratios file: the floors of the others stay at main's recorded values, which sit at 1.0 or below for every page that matters to the gate.
- **Thin-margin shapes (recorded at the sweep):** `sh-manyadopt` (300 roots each adopting the same 30 sheets) 1.23, `sh-onestyle` (300 roots with one `<style>` each) 2.25, `syn-dcmt-mix` (comments of 9 to 16 B and 50 texts of 2 to 5 KB) 1.16. None reads below 1.0, so no weight moved and Home Assistant was not rerun.
- **heap-cap:** all rows pass. The node flood (detached nodes until a `RangeError`, then a `:hover` reveal) peaks higher, since its detached nodes are charged less: engine heap 6.79 to 8.17 MB (cap 12) and on the S3 config 1.69 to 2.05 MB (cap 4), the script reaching 1.86 MB before the reveal (from 1.75). Against `page_heap` (the engine peak is the bytes the page held above the engine's base, strips apart): 8.17 MiB against the P4's 9 MiB, 2.05 MiB against the S3's 2 MiB, each with `DOC_FIXED`'s 0.5 MiB beside it; before the refit 6.79 and 1.69 MiB. The engine peak is not the page's bytes: it holds the JS heap and the runtime, and leaves out the strip cache. The page's own bytes are far below `page_heap`: `measure page-gap` on the flood page at the same `page_heap` (9 and 2 MB) gives the ledger 1.15 and 1.21 times the real bytes (P4: 7.04 charged against 6.12 MB; S3: 0.99 against 0.82 MB, JS heap excluded), and 1.08 with the room opened to the node cap. So no weight moves: the divs and their text children are charged at or above their bytes on both configs. The flood stops at the ledger (`script write refused, page heap exhausted`, 7 185 and 917 nodes): `heap-cap` wires no heap hooks, so the measured check does not run there. On the P4 the page is then cut at the reveal of the 1 000 paragraphs, by the estimate. `heap-cap-script` prints the run's charges on stderr (`flood-charge`).
- **Home Assistant:** `docs/js/ha-fit.md`, "Floors after the root and detached-text refit".
