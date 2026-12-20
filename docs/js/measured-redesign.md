# The measured check, redesigned: the engine's own bytes against what it made

Status: proposal, for review before any code (fourth revision, after the third design review; the allocator's cost measured). Date: 2026-12-09. Builds on ADR 0026 and its amendment of 2026-12-09 (#170).

## Why

ADR 0026's second net compares the page budget with the board's heap reading. On the ESP boards that reading is ESP-IDF's total over all byte-addressable heaps, so it holds bytes the page never made: Wi-Fi, TLS, lwIP, other tasks. Main keeps them from emptying the page with one rule, `cut_at`: after a check over the budget, only growth past the level it left is taken. Two more rules were tried in #170 and withdrawn as unsafe (`cut_freed`, a cut that frees less than asked ends the rounds; `scripts_missed`, script calls' bytes beyond their estimate). What main still does wrong:
- a reading over by bytes no cut frees costs content each time the page grows past it, and refuses the scripts until the next page;
- an under-counted element above the cut point is cut only by rounds that each take the whole overshoot.

All of these rules guess which part of the reading is the page's. This design makes the reading the engine's own bytes, takes the under-count against what the estimate says the page made, and acts on it only once it has outlasted transients.

## Scenarios first

Before the candidate is built, a suite of tests pins what any design must do. Each runs the engine with a modelled reading made of three parts the test controls:
- **tree bytes:** a per-node and per-laid-out-byte figure, recomputed from the document at each reading (a test-only hook that walks the slab), so cuts free them and layout adds them;
- **Rust bytes off the tree:** a static the test moves (a cache, a transient buffer);
- **C bytes:** a second static the test moves (Wi-Fi, TLS).

The reading under main and #170 is all three, as ESP-IDF's total is. Under the candidate it is the first two, and the C bytes enter only the coarse alarm (below). Expected results are stated so that main, #170 and the candidate can be scored side by side.

| scenario | modelled reading | must hold |
|---|---|---|
| **S1, stuck bytes plus small growth** | 3 MB of non-tree bytes, then the page grows 20 rows at a time, six times | no erosion: each growth costs at most what it adds. Persistent Rust bytes that are the engine's (a cache it keeps) are charged once, not per growth; C bytes and transients cost nothing |
| **S2, an under-counted element above the cut point** | one element (a field with a long value) whose layout is 5 MB and estimate 0.1 MB, early in the page | the paint is held, and the page is cut at the next settled reading; the paint that follows fits beside its own growth (as much again) |
| **S3, a reveal after a cut** | a measured cut, then a hidden section shown | checked before its layout (#170's F1 test) |
| **S4, a click handler leaving uncounted bytes** | each click handler (event dispatch, not a host task) adds 1 MB of tree bytes the estimate does not see | the scripts' room shrinks with each, and writes stop once it is gone |
| **S5, an idle animating page** | over the budget by stuck bytes, a CSS spinner running | at most one resolve per 16 ms frame (#161's rule); no walk and no full repaint per frame |
| **S6, other tasks' bytes** | the C static grows 2 MB | nothing is cut or refused while the per-capability alarm stays above its line |
| **S7, a transient** | the Rust static rises 2 MB for one tick (a subresource body, decode scratch, a store compaction) and falls | nothing is cut; at most the paint and growth wait a tick |

## The candidate

### The reading: the engine's Rust bytes

The boards install a counting `#[global_allocator]` over the system allocator, as `embedded-browser-desktop` (`heap.rs`) and `tools/measure` (`alloc.rs`) already do. What it counts:
- the engine, Blitz and Stylo;
- QuickJS, which `rquickjs`'s `allocator` feature routes through Rust's allocator, arenas included;
- the board's own Rust: HTTP bodies, the blob store's buffers.

ESP-IDF's C components (Wi-Fi, lwIP, mbedTLS, esp-hosted, drivers) call `malloc` directly and never enter. They are handled by the connection charge and the alarm below.

**One relaxed atomic counter.** The simplest form, priced first (see [the measurement](#the-allocators-cost-measured)): one `AtomicUsize`, `fetch_add` on a successful alloc, `fetch_sub` on a dealloc. It is exact across threads by construction, so no registry, slots or torn sums.
- **realloc** counts the change (new size minus old) only when it succeeds; a failed alloc or realloc counts nothing.
- **Internal RAM:** ESP-IDF places an allocation below the board's `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL` size in internal RAM and the rest in PSRAM. The allocator applies the same rule to a third counter, so the reading knows how much of the count sits in internal RAM (the alarm uses it, below).
- **Blocks:** a second counter of live blocks, so that the reading adds the device allocator's per-block cost (TLSF's header, ESP-IDF's poisoning words when on): `real = bytes + blocks × block_cost`, `block_cost` a board constant (`tools/measure` already prices it as "device" bytes).
- **The render's peak** (for the paint, below). Neither ESP-IDF target has `target_thread_local` (measured below), so a per-thread cell is not available without a FreeRTOS call per allocation. Instead the engine sets a flag around a render, and while it is set the allocator keeps the counter's peak (one relaxed load of the flag per allocation otherwise). Other threads' allocations during the render enter that peak and over-state it, on the safe side; other threads' frees during the render lower the counter and can under-state the render's own growth by as much. The engine's render is the only large allocator at that time, and the headroom keeps a 256 KB floor for that error.

**Per-thread counters are not needed:** the single counter passes the speed gates on both chips (below), so there is no registry, no slots and no torn sums to handle.

### Transients: subtracted where they are held, and outlasted where they are not

A cut is permanent, so no transient may cause one. Three measures, all needed:
- **Holders report.** The holders of bytes that are not the page's report what they hold, and the reading subtracts it, as it subtracts the strip cache and the keyboard today:
  - transient: the network layer (queued response bodies and stream chunks not yet delivered), the blob store (a put or compaction in flight), the image decoder (scratch while a decode runs);
  - engine-wide and lasting across pages: the store's index, the font and glyph caches, and any source text kept beyond the page (a script's source the store keeps), so that a page is not cut for them.
  - not holders: the renderer's own scene and scratch. The renderer is made fresh with each page, so what it keeps between renders of the page is the page's (in `real`, against what `made` charges for the paint, so any surplus is `under`), and what it allocates only inside a render is the paint's (`paint_headroom`, below). Each byte is in exactly one of the three.

  A report covers only Rust-allocated bytes (C buffers are not in the reading and must not be subtracted from it), and each byte is released exactly once: the holder keeps it in a guard that adds on creation and subtracts on drop. A test checks that each transient holder's report returns to 0 when idle.
- **Rise slowly, fall at once.** `under` (below) may fall at any reading. A rise acts in two steps:
  1. at once, only reversibly: the paint waits (the panel keeps its last frame), new subresources and prefetch wait, and script writes are refused;
  2. into a cut only if it is still there at a settled reading: one taken after the tick has delivered nothing, run no decode and has no store operation in flight (or after one more tick when it has).

  S7's transient is then gone before it can cut, and S2's under-count is still there and cuts, one tick later, with the paint still held.
- **A floor for the wait.** A held paint must end: once a cut has left nothing more to remove (the page is down to its note, or the cut search finds no cut point), the paint goes ahead and the alarm (below) takes over. The panel never freezes on a page the cut cannot shrink.
- **A check when it matters.** A resolve is forced only when `under` rose since the last check (S5): an animating page with a steady `under` keeps #161's frame rule.
- **Where `under` is read:** at each check before and after a layout, before each host call, and in event dispatch, so a click handler's bytes (S4) reach the scripts' room before the next handler runs.

### The ledger `under` is taken against

`under = max(0, real − made)`, where `made` is what the estimate says the page's bytes are, never what it holds back:
- **in `made`:** the style rules, the decoded images, the layout and node slots counted by the check before the layout just made (`laid` and the slab: after a layout, `made` includes that layout, as the estimate charged it), the script charge (the facade's nodes, text and detached trees), and the live JS bytes (`meter.used()`);
- **held images and kept source text:** the image bodies held until the first cut, and the document's or scripts' source text the engine keeps, are either in `made` where the estimate already charges them (the script bytes the JS meter holds) or reported as holders; never neither, or they read as an under-count;
- **not in `made`:** the stylesheet and image reserves, the JS hold-back (`js.reserve`), the scripts' slack and claim, the typing bound, the note's room, and the connection charge (its bytes are not in `real`). An unused reserve must not hide an under-count, so these stay on the spending side of the budget only.

`under` then enters the ledger as one more term that the existing consumers take as they take any other: the cut's budget is `page_heap − fixed − under − paint_headroom`, so a cut gives back the layout's share as now and leaves room for the paint that follows it (without `paint_headroom` here, a page that fits its budget but not its paint would wait for ever); the scripts' room loses `under`. `cut_at` goes away, and nothing like `cut_freed` or `scripts_missed` is needed: an under-count that a cut removes falls out of `under` at the next reading, and one it cannot remove stays charged once (S1) instead of being taken again at each growth.

### Paint

After the layout fits, the paint can add as much again (a 64 KB field value: 5.3 MB in layout, 5.0 MB more in its first paint) and peaks inside a render (eight fields: 17.5 MB peak against 8.6 MB after). The render's peak (above) is taken on the same reading the check uses: the count less the holders' reports and the outside bytes, so the headroom and `under` are in one unit. A render's sample is its peak above the larger of its start and its end: what it allocated and gave back. What it kept (the renderer's scene growing with the page) shows in `real` after the render and so in `under`, never also in the headroom. Before a paint the check requires `real + paint_headroom ≤ page_heap`, where `paint_headroom` is the most the recent samples reached, decaying as the layout surprise does. Over it, the paint waits and the next settled reading cuts (S2).
- **The first paint** has no render to go by: `paint_headroom` starts at the last layout's surprise (what the layout made beyond its estimate is what the paint will draw), never below 256 KB. Not `under`: stuck bytes are in `under` already, and counting them again here would cut the page for them twice (S1).

### The base across navigations

The page's bytes are counted from a base taken when the document starts, after the old page, its scripts and its renderer are dropped. Some of the old page's bytes go later (a deferred release, a thread's buffer freed after the new base). The reading would then fall below the base, and the next page would be credited with bytes it never had. The base is therefore lowered whenever the count less the outside bytes falls below it (re-based on drift down; never raised), and a test pins it: navigating from a large page to an empty one, the count after the old page's drops have settled returns to the base and does not drift below it.

### Connections in C

mbedTLS, lwIP and esp-hosted allocate per connection outside the count (a TLS session with 16 KB record buffers is about 40 to 50 KB; to be measured per board). The network layer knows the page's open connections, so each open connection is charged a board constant as a ledger term on the spending side, like a reserve (off the page's room, never in `made`, since its bytes are not in `real`), up to the connection cap. Charging the open ones rather than reserving the cap keeps idle pages from paying.

### The alarm on ESP-IDF's own figures

What the count cannot see stays visible only to ESP-IDF: the allocator's fragmentation beyond the per-block cost, C allocations other than the connections, and internal RAM, which DMA buffers, Wi-Fi and the FreeRTOS stacks need. The alarm is mandatory and per capability:
- internal RAM's free bytes and largest free block (`MALLOC_CAP_INTERNAL`), and the PSRAM's largest free block;
- the free sizes (`heap_caps_get_free_size`, constant time) at each check; the largest free block (`heap_caps_get_largest_free_block`, which may walk the free lists) only at a low rate (once a second) or when a free size is within a margin of its line;
- below a board's soft lines, the engine refuses growth (subresources, script writes, prefetch) and logs it, at once (it is reversible);
- below the hard line, it cuts, under the same rule as `under`: only at a settled reading, so a transient dip (a TLS handshake, a Wi-Fi burst) cuts nothing;
- what a cut can free differs by capability. Most of the page sits in PSRAM (the tree, the layout, the QuickJS heap's arenas: blocks above the always-internal size); a cut frees PSRAM in proportion. In internal RAM the page holds only its small blocks, which the internal counter (above) gives. On a PSRAM line the cut takes its share as an over-budget page would; on an internal line it is asked for no more than the page's internal bytes, and when those are too few to reach the line, the page is not cut at all: growth stays refused and the log says why.

### QuickJS

The fork's arenas come from the Rust allocator, and `alloc.rs`'s meter counts the same calls. The JS bytes are then in both `real` and `made` and must cancel exactly, or the difference is a permanent false `under`. This becomes a gate: a test under the counting allocator runs JS-only work (allocation churn, collections, evictions) and asserts that the count's change equals the meter's, to the byte; heap-cap in CI runs with the new reading.

## Feasibility, to check before building

- **Allocator cost:** measured, below.
- **The holders' reports:** the list of transient holders is complete when, in `tools/measure`, the reading less the reports minus `made` stays flat across a page's load with nothing under-counted.
- **`heap_caps_get_largest_free_block`'s cost** at a check.
- **Per-connection C bytes** on the P4 (esp-hosted) and the S3 (native Wi-Fi), with and without TLS.

## The allocator's cost, measured

Branch `alloc-count-bench` (draft PR #171, not for merge): `boards/count_alloc.rs`, one relaxed `AtomicUsize` (`fetch_add` on a successful alloc, `fetch_sub` on a dealloc, the change on a successful realloc), as the global allocator of the P4 and S3 boards behind a `count-alloc` feature.

- **P4** (cross-p4: QEMU with an instruction count, the speed suite and the JS measurements), against main's run at b12c20e:
  - load steps: dashboard +0.39 %, article +0.21 %, links +0.34 %, bigpage +0.11 %, textpage +0.29 %;
  - within them parse at most +0.22 %, style +0.27 %, layout +0.13 % to +0.65 % (+1.6 % on the 6 M-instruction effects layout, 0.1 M);
  - frames, fills, taps and drags: 0.00 % to +0.09 %;
  - the JS reload: 30 578 µs against 30 567 (+0.04 %); the JS corpus lines are unchanged;
  - the speed gate (15 % of the baseline) passes; every step is within 0.7 % of main except the 0.1 M above.
- **S3** (the S3 browser in QEMU with `-icount shift=0`, so 1 ms of guest time is 1 M instructions; the dashboard from flash):

  | build | load | render |
  |---|---|---|
  | plain | 39 M | 342 M |
  | count-alloc | 39 M | 341 M |
  | js | 35 M | 341 M |
  | js, count-alloc | 35 M | 341 M |

  No change at this resolution (1 M instructions, 2.6 % of the load); the S3's `fetch_add` is an `S32C1I` loop, and it does not show.
- **`rustc --print cfg`:** `riscv32imafc-esp-espidf` (P4) and `xtensa-esp32s3-espidf` (S3) both have `target_has_atomic="32"` and `="ptr"`, and neither has `target_thread_local`.

- **The counter as specified** (bytes, live blocks, bytes below a 16 KB always-internal size, and the peak kept while a flag is set, here set for the whole run: the worst case; f780710):
  - P4, against main at b12c20e: load +0.29 % (article) to +0.84 % (links); the largest step +1.6 % (the 6 M-instruction effects layout, 0.1 M); parse at most +1.4 %, layout at most +1.3 %; the JS reload 30 597 µs against 30 567 (+0.10 %); the speed gate passes.
  - S3, in µs of guest time (instructions / 1 000): load 39 629 → 41 886 (+5.7 %) without JS and 35 815 → 36 174 (+1.0 %) with it; render 340 091 → 340 517 (+0.13 %) and 340 076 → 340 415 (+0.10 %). Each counter is an `S32C1I` loop there, and the peak's `fetch_max` another, run here at every allocation; on the device the peak runs only inside a render.

**Decision:** the single relaxed counter passes the speed gates on both chips. The per-thread design (registry, slots, torn sums, TLS) is dropped; the render's peak is kept as above.

## Order

1. The scenario suite against main and against #170: record which pass.
2. The allocator's cost: done (above).
3. The QuickJS cancellation gate and the holders' reports, in `tools/measure`.
4. An ADR superseding the reading part of ADR 0026 and `cut_at`, once the owner has seen this.
5. The candidate behind the suite, then heap-cap, the page-gap gate and the HA floors.

## Built (ADR 0030): figures measured on the host

- **Scenarios** (`scenario_tests.rs`, a modelled reading): on main S1, S2, S3, S4, S6, S7 and the base test failed and S5 passed; on the new reading all pass.
- **The cancellation gate** (`crates/embedded-browser-js/tests/count_cancels.rs`): under the counting allocator, eight rounds of JS-only churn and collections: the allocator's change equals `JsMeter`'s to the byte after every round.
- **heap-cap's hard-cap test** (`measured_cap.rs`) still levels under its cap: measured cuts 1, script room bound 1, refused writes 373.
- **Flatness** (`tools/measure/src/flat.rs`): real less made across a load and eight scrolls moves within 52 KB (textpage), 78 KB (article), 67 KB (links) and 0.2 KB (dashboard), at a level of 0.15 to 1.0 MB: the renderer's own buffers, made on the first render after the base.
- **Engine-wide caches across pages:** none. Blitz's font context is made per document (`font_ctx()`), the renderer per page. The keyboard (while shown) holds its own font context and renderer, which `keyboard_bytes` does not count: they show as `under` for as long as it is up.

### Re-review changes (ADR 0030, "Re-review changes")

- **Gate and cut keep different paint figures:** the gate the largest of the last 8 renders (a hold is reversible), the cut the largest figure two of them agree on within 25 % (a cut is not). The `gate_open` waiver lets a paint held only for an unconfirmed larger sample go ahead once a check cuts nothing; without it a single other-thread spike would hold the paint for good. Scenarios: alternating small and multi-MB repaints get room for the large ones; a one-off spike holds one paint, the gate reopens, nothing is cut.
- **PSRAM block line:** `HeapAlarm::Fragmented`: while the largest free block is below one strip the strip cache is evicted first, then the paint is held, 1/8 of the page is cut at a settled reading, and the paint goes ahead with one log line (a cut frees bytes, not the largest block). One such cut per page, so a flapping line cannot erode it. Internal RAM's block line stays `Soft`. Open: fallible strip allocation (`try_reserve`, skip the band on failure).
- **A download at a constant figure is settled:** a holder figure unchanged since the previous tick no longer keeps the reading unsettled; `base` lowers only when nothing is in flight.
- **Known limitation:** a cache that grows during a layout is counted again as that layout's surprise, because over one layout the rise of `under` equals the surprise itself. It errs safe (more paint room, never a cut) and decays by half per layout.

### HA floors (composed, real Shadow DOM, NDEBUG, names in the record; local tapes)

Main has moved since the floors of 24.0 / 24.5 MB were recorded (web APIs #167, responsive images #169): main at b12c20e, this branch's base, now passes at **24.5 MB (125 entities) and 25.5 MB (500)**, failing one step below (clean). This branch passes and fails at the same caps with the same bytes to 0.01 MB: 22.97 / 23.26 MB at the peak (requested / device) and 22.75 at rest at 125; 23.89 / 24.19 and 23.47 at 500; nodes 5 996 / 6 201, refused 0, problems 0. At the end of a 24.5 MB run at 125 entities the estimate holds 2.3 MB more than the page's bytes (`under` 0).

