# The page budget against the bytes

Date: 2026-12-04. Why Home Assistant needed a `page_heap` 3.5 to 5 MB above what the process really allocates, what was over-charged, and what is left. Nothing here is specific to HA: the cause was a per-node charge that every script-built page pays.

## Short answer

- **The gap was one charge:** every text node a script creates was charged an inline element's weight (1 610 B, `cost::script_text_unit`), whatever its text. UI libraries keep thousands of empty text nodes as binding anchors; on wasm32 such a node holds 0.35 KB (0.47 KB under `white-space: pre`), and the layout bound already charges it 0.28 KB. On HA's composed page (real Shadow DOM, 125 entities) that charge was **4.5 MB** of the 6.6 MB script charge, for about 2 900 nodes.
- **The fix (this PR):** text of only whitespace, or none, now carries the whitespace node's weight (280 B) instead, and the weight follows `set_text`, so an empty anchor that gets content is charged as content and flipping does not add up. `CASCADE_SELECTOR` is refit on wasm32: 280 B, from 430 B (x86-64).
- **New floors, same bytes:** composed (store, native Intl, `idb`, `strips`), real Shadow DOM, wasm32:

  | entities | `page_heap` before → after | peak, requested / device | at rest |
  |---|---|---|---|
  | 125 | 31 → **27.5** | 26.45 / 26.73 | 26.22 |
  | 500 | 32.5 → **28.5** | 27.53 / 27.83 | 27.15 |

  The pass checks hold at both floors (probes, cards, states, nodes, push, dialog; refused 0, problems 0). Both floors are now under the 29.6 MB the P4 has free.
- **What is left between `page_heap` and the peak** (125 entities, at the floor, ledger at its largest): 27.50 budget against 26.45 MB at the peak, of which 1.19 MB strip cache and about 0.4 MB engine fixed part are not charged at all:
  - JS slack, 1.00 MB: deliberate (`js_slack`, the collector's pacing margin and the stop rule);
  - two copies of the longest string that crossed the facade, 0.06 MB: deliberate;
  - the search's 0.5 MB step: 0.29 MB unused;
  - the page side over-charged by about 1.5 MB: 8.1 MB charged (layout 4.52, script charge 2.86, wrappers 0.70 on the meter) against about 6.6 MB measured. The layout weights are bounds fit on parsed pages; script-built boxes, written attributes (charged twice) and constructed sheets cost less than charged. These are safety margins, not measured to be needed here, but they are what keeps text-heavy and parsed pages from under-counting, so they stay.
- **Not the cause:** the strip cache is not charged at its maximum (it is not in `page_heap` at all); the JS meter does count compact-arena chunks whole, but that is the bytes the allocator holds; the page ledger and the JS meter do not count the same bytes twice (the meter's 0.70 MB of wrappers is host memory outside QuickJS's heap).

## How it was measured

- **`ha-fit` with the ledger's terms:** `ha-fit-run` prints `ha-fit-ledger` lines (feature `alloc-tag`, `Browser::ledger_terms`): the terms the cut and the facade keep within `page_heap` (rules, images, layout and slab, script charge, reserves, the JS meter's bytes, slack, crossing), at the allocator's peak, at the ledger's largest total and at rest. A refused write's log line now also gives the claim's terms (`alloc-tag` builds only).
- **At the old floor (31 MB, 125 entities):** charged 30.98 MB: layout 4.52, script charge 6.57, JS meter 18.78, slack 1.00, crossing 0.06, rules and note 0.05. Measured at that instant: 26.12 MB live, of which 18.04 QuickJS heap and 1.19 strip cache. At 30.5 MB the refused write gave the charge's split: written bytes 2.32 MB (charged twice), detached 0.67, sheets 0.85, cascade data 0.55. A build with the text unit at 0 charged 2.05 MB instead of 6.57.
- **`measure page-gap <page | js corpus dir>`** (new): loads a page in the QuickJS host on the replayer, measures an empty page first (the engine's fixed part, 0.40 MB on wasm32), and prints the ledger's terms against the page's live bytes at rest (after a collection), without the strip cache. Synthetic pages of 8 000 script-made nodes each (wasm32, bytes outside QuickJS's heap, the meter's wrapper bytes included in the charge):

  | shape | measured MB | charged before | charged after |
  |---|---|---|---|
  | empty text nodes in one `div` | 2.77 | 15.85 | 5.70 |
  | `' '` nodes in one `div` | 2.78 | 16.16 | 6.02 |
  | `' '` nodes under `white-space: pre` | 3.76 | 16.16 | 6.02 |
  | `span` + empty text (4 000 each) | 4.34 | 14.78 | 9.71 |
  | `' node N'` nodes in one `div` (heap-cap's attached flood) | 9.37 | 16.80 | 16.80 |
  | `'x'` nodes in one `div` | 3.81 | 14.03 | 14.03 |
  | empty nodes filled later (`data = ' node N'`) | 9.37 | 16.80 | 16.80 |
  | `div` + `'Item N'` (4 000 each) | 10.71 | 20.04 | 20.04 |
  | template clones (2 000 of 4 nodes) | 7.57 | 12.96 | 12.96 |

  Every shape stays charged at 1.6 times its bytes or more. Content-bearing text keeps the full unit: the flood of `'x'` holds 0.48 KB a node against 0.22 KB without the unit.
- **Corpus pages** (`page-gap`, default P4 limits): `testpages/article.html` 2.65 MB measured against 2.44 charged, `testpages/dashboard.html` 0.86 against 0.52, the J2 dashboard 0.31 against 0.13, htmx 0.09 against 0.05. On these pages the ledger has no over-charge to remove; the difference is font and raster state inside the fixed part that `page_heap` leaves out (docs/m1/truncate.md: about 2 MB), and none of them has a script text node the fix touches.
- **Cascade data, wasm32** (`measure shadow-heap` on `testpages/shadow-sheets.html` and three variants of its lists): the page against itself with each kind's list one shared sheet shorter (41 lists both, 2 862 against 2 062 selectors, same roots and sheets) differs by 214 288 B: 268 B a selector. With `CASCADE_SELECTOR` at 280 B every variant stays charged at 1.43 to 1.45 times its bytes (41 lists or 3), and the marginal 800 selectors at 224 000 B against 214 288. On HA the cascade charge falls from 0.55 to 0.40 MB.

## Open

- **Detached script-made elements are charged 2 % under their bytes** (8 000 detached `div`s in trees, held from JS: 4.40 MB against 4.33 charged; the `HIDDEN` unit plus the meter's wrapper estimate). Before this change too. A few tens of bytes more per detached node (`cost::detached_unit`) would cover it; the fixed part's margin covers it today.
- **Content text in many runs grows faster than `TEXT` per byte:** `' node N'` holds 1.17 KB against 0.48 KB for `'x'`, about 77 B a byte against the 41 charged. The unit covers runs up to about 40 bytes; a script appending thousands of separate 60-byte nodes to one element would be under-charged (before this change too). A per-byte term for script text would close it.
- **The shim** (`js-web-components`) gains the same: its script text nodes are the same Lit anchors.
