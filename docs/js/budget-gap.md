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

Script-built boxes are still charged 1.7 to 2.5 times their bytes (template clones, 8 000 attached `div`s). A separate weight for them could give back about 1 MB on HA; it was left out because the fit needs a wide set of script-built shapes and this pass already moved the weights.

Known gaps, none new with this pass:
- **Text a script writes** is charged without the layout and glyph terms until the next cut check, and the peak can fall inside the script run. The old term for long text had the same gap; the new terms are larger.
- **GC pacing** follows meter growth, so garbage that holds DOM charge but few JS bytes is not collected after the first GC of an entry. Pacing on the charge a collection freed would be sturdier.
- **Long-line blind spots:** flex and grid items laid out at `max-content`, `word-break: keep-all`, `::before`/`::after` content, and the font of slotted text.
