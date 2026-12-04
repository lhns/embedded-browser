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

  On these pages the ledger has no over-charge to remove, and none of them has a script text node the fix touches. The difference should be the per-page part of the fixed allowance that `page_heap` leaves out (fonts and raster state, all under 0.4 MB here). That attribution is not measured.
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

## Proposals (not built)

1. **Collect before refusing a facade write.**
   - `DomFacade::room_for` refuses as soon as the scripts' claim leaves no room, and the claim counts the JS heap's garbage. The cut check asks the host to collect first (`gc_wanted`); the facade does not.
   - At the 30.5 MB refusal the JS meter held 19.66 MB, against about 18.5 MB at rest: up to 1.1 MB of garbage. Not measured how much a collection there would free.
   - A collection inside a host call would also need QuickJS's consent to run there.
2. **Detached script-made elements are charged 2 % under their bytes**: 8 000 detached `div`s in a held tree, 4.40 MB against 4.33 charged. This predates this change; the fixed part's margin covers it today. A few tens of bytes more per detached node (`cost::detached_unit`) would close it.
3. **Content text in many runs grows faster than `TEXT` per byte.** `' node N'` holds 1.17 KB against 0.48 KB for `'x'`: about 77 B a byte against the 41 charged. The unit covers runs up to about 40 bytes. A script appending thousands of separate 60-byte nodes to one element would be under-charged, before this change too. A per-byte term for script text would close it.
4. **Layout weights for script-built boxes:** template clones are charged 1.7 times their bytes, and 8 000 attached empty `div`s 2.5 times. A separate weight for script-made boxes could take about 1 MB off HA's floor. It needs a fit over more script-built shapes than these.
