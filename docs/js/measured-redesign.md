# The measured check, redesigned: the engine's own bytes as one ledger term

Status: proposal, for review before any code. Date: 2026-12-09. Builds on ADR 0026 and its amendment of 2026-12-09.

## Why

ADR 0026's second net compares the page budget against the board's heap reading. On the ESP boards that reading is ESP-IDF's total over all byte-addressable heaps, so it holds bytes the page never made: Wi-Fi, TLS, lwIP, other tasks. Three rules were put on top of it to keep those bytes from emptying the page or blocking the scripts:
- `cut_at`, the level a check left the page at, after which only growth past it is taken;
- `cut_freed`, a cut that frees less than it was asked ends the rounds (#170, withdrawn);
- `scripts_missed`, what script calls add beyond their estimate (#170, withdrawn).

The review of #170 found the second and third unsafe: `cut_freed` leaves an under-counted element above the cut point to the paint, and `scripts_missed` misses the event path and goes stale. They were withdrawn. What is left on main still errs the other way: a reading that stays over by bytes no cut frees costs content at every round and refuses the scripts until the next page.

All three rules exist only to guess which part of the reading is the page's. The guess goes away if the reading holds only the engine's own allocations.

## Scenarios first

Before the candidate is built, a suite of tests pins what any design must do. Each runs the engine with a modelled reading: bytes that follow the tree (a per-node and per-laid-out-byte figure the test sets, so cuts free them) plus bytes that do not (a static the test moves). The reading is a plain `fn() -> usize` over thread-local state the test drives; the model's tree bytes are recomputed from the document at each reading (a test-only hook that walks the slab). Expected results are stated so that main, #170 and the candidate can be scored side by side.

| scenario | reading | must hold |
|---|---|---|
| **S1, stuck bytes plus small growth** | 3 MB of non-tree bytes, then the page grows 20 rows at a time, six times | the page is not eroded: after the growths it keeps what it had plus what fits; no cut takes the stuck 3 MB |
| **S2, an under-counted element above the cut point** | one element (a field with a long value) whose layout is 5 MB, the estimate 0.1 MB, placed early in the page | it is cut within the rounds after its layout, before the paint; the page does not reach the paint over the budget |
| **S3, a reveal after a cut** | a measured cut, then a hidden section shown | checked before its layout (#170's F1 test, kept) |
| **S4, a click handler leaving uncounted bytes** | each click's handler (event dispatch, not a host task) adds 1 MB the estimate does not see and no cut frees | the scripts' room shrinks with each, and writes stop once it is gone; they do not go on after a check |
| **S5, an idle animating page** | over the budget by stuck bytes, a CSS spinner running | no resolve per tick: one per 16 ms frame (#161's rule), no walk and no full repaint per frame |
| **S6, other tasks' bytes** (candidate only) | the board's total grows 2 MB (Wi-Fi), the engine's own count does not | nothing is cut or refused; the coarse alarm (below) stays quiet below its line |

S1, S4 and S6 are where main errs safe at the cost of content or scripts; S2 is where `cut_freed` erred unsafe; S5 is where #170's `dirty` erred.

## The candidate

1. **The reading is the engine's own allocations.** The boards install a counting `#[global_allocator]` over the system allocator, as `embedded-browser-desktop` (`heap.rs`) and `tools/measure` (`alloc.rs`) already do: one relaxed atomic add or subtract per allocation, no system call. `Config::heap_used` reads it. What is counted is everything Rust allocates in the process:
   - the engine, Blitz and Stylo;
   - QuickJS, which `rquickjs`'s `allocator` feature routes through Rust's allocator, its arenas included (`embedded-browser-js/src/alloc.rs` sits on top of that and stays the JS meter);
   - the board's own Rust: the HTTP bodies and the blob store's buffers.

   ESP-IDF's C components (Wi-Fi, lwIP, mbedTLS, the drivers) allocate with `malloc` directly and never enter. The ESP-IDF total stays, if at all, as a coarse alarm: below a free-heap line the engine refuses new subresources and script writes, logged, independent of the page's ledger.
2. **One ledger term instead of three rules.** The page's bytes (the count since the document started, less the strip cache, the keyboard and the document's fixed part, as now) are compared with what the ledger holds:
   - `under = real − ledger`, when positive, is what the estimate missed;
   - it enters the ledger as one term, smoothed downward only at a check (it rises at once, falls when a check sees it fall), and the existing consumers take it as they take any other term;
   - the cut's budget is `page_heap − fixed − under`, so a cut gives back the layout's share as now;
   - the scripts' room loses `under` like any other ledger term.

   `cut_at` goes, and `cut_freed` and `scripts_missed` (withdrawn from #170) are not needed. Bytes no cut can free and that are the engine's own (caches, JS heap the meter already holds) are in the ledger already or in `under`; a cut that cannot lower `under` is not asked to, because the term only rises when the count does.
3. **Where it is read:** where the check reads now (before and after each layout, before each host call and in event dispatch), each a load of one atomic.

What this does to the scenarios: S1 and S6 lose their stuck bytes (not counted, or in `under` once, not growing per round); S2 is cut in the rounds because `under` rises with the field's layout and the next round's budget falls with it; S4's handler bytes stay in `under` until a check sees them fall; S5 needs no forced resolve, since nothing waits for a check to end a refusal.

## Feasibility, to check before building

- **Cost on the P4.** A counting global allocator adds an atomic add per `alloc`/`dealloc`/`realloc`. The cross-p4 speed suite counts instructions; build it once with the allocator on and compare against the baseline (within its 15 %). Expect well under 1 % on frame and layout; parse and style allocate most and are the ones to watch.
- **QuickJS and its arenas.** The fork pools blocks up to 512 B in 4 KB arenas taken from the Rust allocator: the count sees whole arenas, as the device's heap does. `alloc.rs`'s meter counts the same arenas, so JS bytes appear in both `real` and the ledger's JS term and cancel in `under`; check that by a heap-cap run with the reading switched.
- **Threads.** Rust threads in the process (the blob store's thread, `embedded-browser-esp`'s spawned tasks, the network client) allocate through the same allocator. Their buffers are the engine's and belong in the reading, as on the desktop. A per-thread count, as the test allocators keep, is not needed and would cost a TLS lookup per allocation on FreeRTOS.
- **ESP-IDF specifics.** `std` on ESP-IDF allocates with `malloc` from the default capabilities; the wrapper must keep that (PSRAM placement and alignment unchanged). Allocations made before `main` and by C code that Rust calls (ESP-IDF's HTTP client, if a board uses it for bodies) are not counted; list them per board.
- **What stays.** The estimate (`cost.rs`) stays the predictor and the first net; the page-gap gate still holds it. The ESP-IDF reading leaves the core: the boards stop passing it as `heap_used`.

## Order

1. The scenario suite against main, then #170: record which pass.
2. The allocator on the P4 speed build: the cost.
3. An ADR superseding the reading part of ADR 0026 and the rules on top of it, once the owner has seen this.
4. The candidate behind the suite, then heap-cap, the page-gap gate and the HA floors.
