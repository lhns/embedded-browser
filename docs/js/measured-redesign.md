# The measured check, redesigned: the engine's own bytes against what it made

Status: proposal, for review before any code (second revision, after the first design review). Date: 2026-12-09. Builds on ADR 0026 and its amendment of 2026-12-09 (#170).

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
| **S2, an under-counted element above the cut point** | one element (a field with a long value) whose layout is 5 MB and estimate 0.1 MB, early in the page | the page never reaches the paint over its budget: the layout's bytes are cut within the rounds, and the paint's own growth (as much again) is held for |
| **S3, a reveal after a cut** | a measured cut, then a hidden section shown | checked before its layout (#170's F1 test) |
| **S4, a click handler leaving uncounted bytes** | each click handler (event dispatch, not a host task) adds 1 MB of tree bytes the estimate does not see | the scripts' room shrinks with each, and writes stop once it is gone |
| **S5, an idle animating page** | over the budget by stuck bytes, a CSS spinner running | at most one resolve per 16 ms frame (#161's rule); no walk and no full repaint per frame |
| **S6, other tasks' bytes** | the C static grows 2 MB | nothing is cut or refused while the per-capability alarm stays above its line |
| **S7, a transient** | the Rust static rises 2 MB for one tick (a subresource body, decode scratch, a store compaction) and falls | nothing is cut; at most the paint and growth wait a tick |

## The candidate

### The reading: the engine's Rust bytes, per thread

The boards install a counting `#[global_allocator]` over the system allocator, as `embedded-browser-desktop` (`heap.rs`) and `tools/measure` (`alloc.rs`) already do. What it counts:
- the engine, Blitz and Stylo;
- QuickJS, which `rquickjs`'s `allocator` feature routes through Rust's allocator, arenas included;
- the board's own Rust: HTTP bodies, the blob store's buffers.

ESP-IDF's C components (Wi-Fi, lwIP, mbedTLS, esp-hosted, drivers) call `malloc` directly and never enter. They are handled by the connection charge and the alarm below.

**Counters per thread, summed at the reading.** Each thread keeps its own counter, written only by that thread with a plain load and store (no read-modify-write); a reading sums the counters of the live threads plus a retired total that a thread adds its counter to when it exits. Cross-thread frees (a body allocated on the network thread, freed on the engine's) cancel in the sum, so the total is exact.
- **Cost:** a `thread_local!` with a const initializer is a `tp`-relative load on the P4 (RISC-V) and a `THREADPTR` read on the S3 (Xtensa), not a FreeRTOS call. The first revision's cost argument against per-thread counting was wrong. Per-thread counters avoid the S3's lack of an atomic add (`fetch_add` is a `S32C1I` compare-and-swap loop there) on every allocation.
- **To verify:** that the ESP-IDF Rust targets have `target_thread_local` (static TLS in each task's TLS segment), that the counter needs no lazy init inside the allocator (no recursion), and how the thread registry learns of threads that ESP-IDF tasks start outside Rust's `std::thread`.
- **Per-thread sums are not used to attribute bytes to threads:** a buffer that moves between threads would leave one counter high and the other low. Only the sum is read.
- **realloc** counts the change (new size minus old) only when it succeeds; a failed alloc or realloc counts nothing.
- **Blocks:** the allocator also counts live blocks, so that the reading can add the device allocator's per-block cost (TLSF's header, ESP-IDF's poisoning words when on): `real = bytes + blocks × block_cost`, `block_cost` a board constant (`tools/measure` already prices it as "device" bytes).

### Transients: subtracted where they are held, and outlasted where they are not

A cut is permanent, so no transient may cause one. Three measures, all needed:
- **Holders report.** The holders of the large transient buffers report the bytes they hold, and the reading subtracts them, as it subtracts the strip cache and the keyboard today: the network layer (queued response bodies and stream chunks not yet delivered), the blob store (a put or compaction in flight), and the image decoder (scratch while a decode runs). Each is one counter its owner keeps; a test checks that each holder's report returns to 0 when idle.
- **Rise slowly, fall at once.** `under` (below) may fall at any reading. A rise acts in two steps:
  1. at once, only reversibly: the paint waits (the panel keeps its last frame), new subresources and prefetch wait, and script writes are refused;
  2. into a cut only if it is still there at a settled reading: one taken after the tick has delivered nothing, run no decode and has no store operation in flight (or after one more tick when it has).

  S7's transient is then gone before it can cut, and S2's under-count is still there and cuts, one tick later, with the paint still held.
- **A check when it matters.** A resolve is forced only when `under` rose since the last check (S5): an animating page with a steady `under` keeps #161's frame rule.

### The ledger `under` is taken against

`under = max(0, real − made)`, where `made` is what the estimate says the page's bytes are, never what it holds back:
- **in `made`:** the style rules, the decoded images, the layout and node slots the last check counted (`laid` and the slab), the script charge (the facade's nodes, text and detached trees), and the live JS bytes (`meter.used()`);
- **not in `made`:** the stylesheet and image reserves, the JS hold-back (`js.reserve`), the scripts' slack and claim, the typing bound, the note's room, and the connection charge (its bytes are not in `real`). An unused reserve must not hide an under-count, so these stay on the spending side of the budget only.

`under` then enters the ledger as one more term that the existing consumers take as they take any other: the cut's budget is `page_heap − fixed − under`, so a cut gives back the layout's share as now; the scripts' room loses `under`. `cut_at` goes away, and nothing like `cut_freed` or `scripts_missed` is needed: an under-count that a cut removes falls out of `under` at the next reading, and one it cannot remove stays charged once (S1) instead of being taken again at each growth.

### Paint

After the layout fits, the paint can add as much again (a 64 KB field value: 5.3 MB in layout, 5.0 MB more in its first paint) and peaks inside a render (eight fields: 17.5 MB peak against 8.6 MB after). The counting allocator gives the peak directly: it keeps a peak since a mark, so each render records its own peak above the level it started at. Before a paint the check requires `real + paint_headroom ≤ page_heap`, where `paint_headroom` is the most the recent renders peaked above their start (decaying as the layout surprise does, never below 256 KB). Over it, the paint waits and the next check cuts (S2).

### Connections in C

mbedTLS, lwIP and esp-hosted allocate per connection outside the count (a TLS session with 16 KB record buffers is about 40 to 50 KB; to be measured per board). The network layer knows the page's open connections, so each open connection is charged a board constant as a ledger term on the spending side, like a reserve (off the page's room, never in `made`, since its bytes are not in `real`), up to the connection cap. Charging the open ones rather than reserving the cap keeps idle pages from paying.

### The alarm on ESP-IDF's own figures

What the count cannot see stays visible only to ESP-IDF: the allocator's fragmentation beyond the per-block cost, C allocations other than the connections, and internal RAM, which DMA buffers, Wi-Fi and the FreeRTOS stacks need. The alarm is mandatory and per capability:
- internal RAM's free bytes and largest free block (`MALLOC_CAP_INTERNAL`), and the PSRAM's largest free block;
- read at each check (not per allocation); the cost of `heap_caps_get_largest_free_block` is to be measured, since it may walk the free lists;
- below a board's lines, the engine refuses growth (subresources, script writes, prefetch) and logs it; below the hard line it cuts as an over-budget page would.

### QuickJS

The fork's arenas come from the Rust allocator, and `alloc.rs`'s meter counts the same calls. The JS bytes are then in both `real` and `made` and must cancel exactly, or the difference is a permanent false `under`. This becomes a gate: a test under the counting allocator runs JS-only work (allocation churn, collections, evictions) and asserts that the count's change equals the meter's, to the byte; heap-cap in CI runs with the new reading.

## Feasibility, to check before building

- **Allocator cost:** cross-p4's instruction count with the allocator on, against the baseline (within its 15 %), and the same on the S3 in QEMU (per-thread counters make the CAS loop moot there; measure to confirm). Parse and style allocate the most.
- **Per-thread counters on ESP-IDF:** `target_thread_local`, init without recursion, the thread registry (above).
- **The holders' reports:** the list of transient holders is complete when, in `tools/measure`, the reading less the reports minus `made` stays flat across a page's load with nothing under-counted.
- **`heap_caps_get_largest_free_block`'s cost** at a check.
- **Per-connection C bytes** on the P4 (esp-hosted) and the S3 (native Wi-Fi), with and without TLS.

## Order

1. The scenario suite against main and against #170: record which pass.
2. The allocator (per-thread counters, blocks) on the P4 and S3 speed builds: the cost.
3. The QuickJS cancellation gate and the holders' reports, in `tools/measure`.
4. An ADR superseding the reading part of ADR 0026 and `cut_at`, once the owner has seen this.
5. The candidate behind the suite, then heap-cap, the page-gap gate and the HA floors.
