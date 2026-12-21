# Lazy function bodies (`js-lazy-functions`)

Owner decision 2026-12-03: QuickJS keeps a function's compiled body out of RAM until its first call, and can drop it again. Design and choice: [ADR 0018](../adr/0018-lazy-function-bodies.md). Forks: [ADR 0009, amendment 2026-12-03](../adr/0009-blitz-fork.md). Code: `crates/embedded-browser-js/src/lazy.rs`, the `QJS_LAZY_FUNCTIONS` patch in `lhns/quickjs-ng`.

## Short answer

- **Home Assistant's frontend at 32-bit:** the JS heap at rest after start-up, a push and a tap falls by **5.9 to 6.1 MB** against eager bytecode without sources (the fork's sized layout read whole, which costs a little more than stock stripped bytecode, so this figure is somewhat generous), and by **11.5 to 11.7 MB** against today's host (eager, sources kept, feature off: the clean comparison). The blob that serves the bodies (7.1 to 7.3 MB) is in RAM and counted in these figures; on flash or SD it would come off as well.
- **J2 corpus:** small scripts whose functions mostly run: htmx −120 KB peak and −55 KB at rest, the other three within ±10 KB.
- **Time:** HA start-up +7 to +8 % on the host (the extra write and read at compile, +12 %, and body reads, +2 to +5 %); push and tap unchanged. Single runs at 32-bit were faster lazily (fewer collections).
- **Correctness:** QuickJS-ng's own tests and the test262 fast subset pass with every script lazy, and with every body evicted at each GC and interrupt poll; our crates' tests pass with the feature on and off; the corpus and HA give the same DOM as eager.
- **Flash:** +5 840 B on the P4 (measured on the `js-bench` image; `js` turns it on), +9 600 B on the S3 `js` image (off; `js-lazy-functions` turns it on). Stack high-water marks unchanged (P4 457 KB, S3 469 KB on the probe page).

## How it works

1. **Compile hook.** Every script and module the runtime compiles (not direct eval) is written with `JS_WRITE_OBJ_LAZY`: each function is a header (flags, name, counts, closure variables, file and position, and its body's offset and length) where its parent's constant pool holds it, and a body (variables, constant pool with the nested functions' headers only, code, line table, source) laid out depth first after the top-level function's. A module is written with its record. It is read back at once with `JS_ReadObjectLazy`: the top-level function whole, every nested function as a header. Bodies under 64 B are read with their parent.
2. **First use.** A call, a generator or async start, `toString` or writing the function reads its record from the store and attaches the body only once it is complete (a GC during the read sees a header). Out of memory or an unreadable store throws (`InternalError: function body unavailable`) and leaves the header, so a later call retries.
3. **Eviction.** `JS_EvictFunctionBodies` drops bodies not called since the last pass that nothing pins (below). Constant pools stay. The host evicts at its periodic GC and before a GC the core asks for, when the meter's room (its limit minus the JS heap) is under 4 MB, or under a quarter of the limit when that is less; and it evicts every idle body on out of memory (ADR 0018, amendment 2026-12-08; until then: whenever the JS heap held over half its limit). Why: [When bodies are evicted](#when-bodies-are-evicted).
4. **Store.** With a `BlobStore` that pins and `Config::store_secret`, the blob is kept in the store and every read checked (docs/js/j2-design.md section 21); else the blob in RAM (`BodyStore for Vec<u8>`), charged to the JS meter while any function of the script lives. Only the store's read time moves the call's deadline (and is left out of the load budget): not parsing the body, not a GC during the load, nothing for a failed read, and at most the call's own budget in total, so a page that retries a failing or huge load in a loop still ends at about twice its budget. With the blob in RAM the read is a copy, so in practice body loads count as script time. The hook asks the meter before it copies a blob; refused, the script stays as compiled.

## Pins

One rule decides what eviction may drop (ADR 0018, amendment 2026-12-04): a body stays while anything pins it, and `JS_EvictFunctionBodies` drops exactly the bodies with no pin (with or without `JS_EVICT_ALL`; without it, also only those not called since the last pass).

- **The pin:** `js_function_pin(b)` / `js_function_unpin(b)` on the `JSFunctionBytecode`, a 16-bit count in the header's padding (no bytes added). It saturates at 65 535 and then never falls, so an overflow keeps a body for good and never frees one early.
- **Who pins:** every frame of the function, running (`JS_CallInternal`, from entering the frame to returning or throwing out of it) or suspended (generators, async functions and async generators, from `async_func_init` to `async_func_free`, whichever way the frame ends: return, throw, `generator.return`/`throw`, an uncaught exception, a garbage-collected unfinished generator, a never-settled promise collected as a cycle, realm teardown); and the writer while it writes the function.
- **A suspended frame also holds a reference to the bytecode.** A cycle collection can finalize the function object before the frame that runs it; the reference keeps the bytecode reachable for the unpin (it is marked with the frame, so it adds no leak).
- **What it replaced:** a stack walk that marked running functions at each pass, a `writing` bit, and the rule that generators and async functions were never evicted. Async bodies with no frame left now go like any other.
- **For the next steps** (a record that owns more: cold header fields, the pool, nested headers, atoms): drop and rebuild them only for functions with no pin, and pin anything new that holds a pointer into them across a call.
- **Checked by:** `lazy-pin-test.c` in the fork, under ASan and UBSan, evicts every body at every suspension point of generators, async functions and async generators and inside running code, and checks both ways: resumed frames run on (a freed body would be a use after free) and the exact count of bodies freed once frames end (also when a frame and its own closure are collected together). In `QJS_LAZY_STRESS` builds each pass first asserts that every frame on the stack and every live generator, async function and async generator holds a pin.

## Measurements

### Home Assistant (32-bit)

`tools/js-spike/examples/ha_time.rs` on the frontend of docs/js/home-assistant-real.md ("Time"), M0 harness (stub DOM in JS, Chrome-derived fixtures), wasm32-wasip1 under Node. Heap is the harness's count of every QuickJS allocation plus the blobs, stub DOM and live data included; "at rest" is after the final GC. `EB_LAZY` picks the variant in the lazy build.

| Overview (`/`) | eager, sources kept (today) | eager without sources (`EB_LAZY=stripped`, sized layout) | lazy, sources kept (`source`) | **lazy (default)** |
|---|---|---|---|---|
| peak | 51.83 MB | 45.84 MB | 52.67 MB | **40.17 MB** |
| at rest | 50.57 MB | 44.81 MB | 51.40 MB | **38.90 MB** |
| of which blobs | — | 7.29 MB | 19.92 MB | 7.29 MB |
| at rest without the blobs | 50.57 MB | 37.52 MB | 31.48 MB | **31.61 MB** |
| headers / bodies read | — | — | 16 998 / 5 159 | 14 396 / 4 534 |

| Lights (`/light`) | eager, sources kept | eager, stripped | lazy, sources kept | **lazy** |
|---|---|---|---|---|
| peak | 46.83 MB | 41.73 MB | 47.84 MB | **35.66 MB** |
| at rest | 46.56 MB | 41.17 MB | 47.23 MB | **35.07 MB** |
| of which blobs | — | 7.12 MB | 19.42 MB | 7.12 MB |
| at rest without the blobs | 46.56 MB | 34.05 MB | 27.81 MB | **27.95 MB** |
| headers / bodies read | — | — | 16 432 / 4 706 | 13 946 / 4 164 |

- Both pages render the same DOM as eager (the checks' element hashes and the bed light's card class match), with the same errors (the harness's known gaps: `ElementInternals`, icon packs).
- **Against the estimate** (docs/js/home-assistant-real.md: 4.2–4.4 MiB of code instead of 10.9): the saving of 5.9–6.1 MB matches its 6.5–6.7 MiB, less the headers (about 100 B each at 32-bit) of the ~10 000 functions that are created but never called.
- **Peak at load:** the lazy peak is below eager's on both pages: each chunk's compiled tree, its blob and its lazy copy coexist only while that chunk loads.
- **Bytes read** (9.1 MB for 4 534 bodies) exceed the blob: a function's record holds its nested functions' records, which a read copies and skips. From RAM that is a memcpy, but the buffer is the whole record: reloading an evicted bundle wrapper needs a temporary of nearly the blob's size. It is allocated on the JS heap, so the meter refuses it cleanly (out of memory, retried on the next call; test `reloading_an_evicted_wrapper_that_does_not_fit_fails_cleanly`). Since `js-store` a load reads only the function's own body (j2-design section 21: 3.28 MB for 3 981 bodies on a later run).

### J2 corpus (32-bit)

`cargo run --release -p embedded-browser-js --features bench[,js-lazy-functions] --example bench --target wasm32-wasip1`, Tasmota and ESPHome fetched. Page heap without the stub DOM's share, as in quickjs-emulated.md.

| item | eager peak / end | lazy peak / end | bodies read / headers (stub DOM included) |
|---|---|---|---|
| custom dashboard | 320 696 / 305 816 B | 310 263 / 299 263 B | 452 / 454 |
| Tasmota | 378 416 / 305 512 B | 386 898 / 293 393 B | 447 / 452 |
| ESPHome v1 | 330 600 / 302 472 B | 329 353 / 297 137 B | 446 / 446 |
| htmx | 966 776 / 798 472 B | 847 070 / 743 534 B | 598 / 691 |

The stub DOM's 60 KB of JS is compiled lazily too, and nearly all of it runs. The CI run of the P4 emulator (`qemu js-bench speed`, RISC-V, without the fetched Tasmota and ESPHome) completed the dashboard and htmx lazily with the same counts.

### Time

Native x86_64 release (Windows), wall clock, mean of six runs (runs 2 to 4 of `ha_time … 4`, twice each, alternating), and one run each at 32-bit (wasm32 under Node).

| | eager | lazy | change |
|---|---|---|---|
| Overview start-up, host | 2 183 ms | 2 359 ms | +8 % |
| of which compile (lazy: compile, write, read back) | 897 ms | 1 004 ms | +12 % |
| of which the rest (run, render; lazy: body reads) | 1 286 ms | 1 354 ms | +5 % |
| Lights start-up, host | 1 596 ms | 1 715 ms | +7 % |
| of which compile | 845 ms | 951 ms | +13 % |
| of which the rest | 751 ms | 765 ms | +2 % |
| Overview start-up, 32-bit (one run) | 3 476 ms | 3 353 ms | |
| Lights start-up, 32-bit (one run) | 2 791 ms | 2 647 ms | |
| Overview push, host | 24.9 ms | 22.4 ms | |
| Lights push / tap, host | 10.8 / 1.1 ms | 12.5 / 1.0 ms | |

- **The cost is the extra write and read at compile,** about 12 % of compile time, plus 2–5 % for reading bodies on first calls. At 32-bit the single runs went the other way (fewer collections: 4 against 5 at start-up, 3 against 4 in wasm), so the net is within ±8 %.
- On the P4 the relation should hold (reading bytecode is about 45 instructions per byte against 838 to compile, quickjs-emulated.md); not measured in QEMU.

### Async and generator bodies under pins (2026-12-04)

docs/js/code-to-store.md item 4a, built as the pins above. `measure ha-fit` composed (`store,intl,idb,strips`), `--features ha-fit-native-intl,ha-fit-shadow-dom`, wasm32 under Node 26 in a Linux container, before (`main` at `ccf2ae0`) and after, each with its own primed store. MB, requested bytes (device bytes with the per-block cost in brackets).

| | page_heap floor | peak at the same cap | at rest | QuickJS malloc at rest | bytecode / line tables at rest |
|---|---|---|---|---|---|
| 125 entities, before | 31 | 26.47 (26.75) | 26.24 | 16.61 | 0.29 / 0.05 |
| 125 entities, after | 31 | **26.18** (26.46) | **25.95** | 16.13 | 0.02 / 0.00 |
| 500 entities, before | 32.5 | 27.54 (27.83) | 27.15 | 17.47 | 0.29 / 0.06 |
| 500 entities, after | **32** | **27.23** (27.53, at 32.5) | **26.84** | 16.98 | 0.02 / 0.00 |

- **Saving:** 0.29 MB at the peak and at rest at 125 entities, 0.31 MB at 500; the floor at 500 entities falls 0.5 MB. Evictions per run rise from 10 814 to 11 298 (125) and 10 966 to 11 460 (500); bodies read rise by 14 and 30.
- **Kill rule (code-to-store.md): not met.** The census's 0.44 MB asks for 0.35 MB at the peak; 0.29 to 0.31 is 66 to 70 % of it. The bodies do go: QuickJS's own heap falls 0.48 / 0.49 MB at rest, bytecode from 0.29 to 0.02 MB. About 0.19 MB of that stays as free slots in partly used arenas (the census's caveat: a freed small block frees memory only when its arena empties).
- **Correctness:** the fork's `lazy-pin-test.c` passes forced, stressed and stressed with a collection at every allocation (`FORCE_GC_AT_MALLOC`), all under ASan and UBSan, and fails on the commit before (no async body is ever evicted). `tests.conf` 0 errors plain, forced and stressed; the test262 fast subset 52 known errors forced and stressed, as before; test262's async-function, generator, async-generator, `await`, `yield` and `for await` directories (6 282 runs) stressed with a collection at every allocation under ASan: the same 12 known errors as before, no sanitizer report, 23 142 evictions against 19 414. `cargo test -p embedded-browser-js --all-features`: 313 of 317 pass in a loaded container; the others are wall-clock budget tests (`interrupted`, `took 1.3 s`) that fail the same way on `main` there and pass when run alone. The lazy soak (`EB_SOAK=day`, `js-lazy-functions`) passes. J2 corpus peaks (32-bit bench, lazy): unchanged on all four items.
- **Speed:** CI's P4 QEMU suite (`qemu js-bench speed`): event phases dashboard 61.6 → 61.9 ms, htmx 585.3 → 588.0 ms (+0.5 %, under the 5 % rule); peaks and bodies read unchanged on both.

## When bodies are evicted

Measured 2026-12-08 (`main` at `3b41875`). The question: does code leave RAM only when memory is short? With names in the record on (`js-lazy-record-atoms`, on for the P4) a body read costs about 40 µs on the P4, so every body that eviction makes Home Assistant read again costs time on a push or a tap.

### Findings

- **Today, eviction on a big page runs at every check, whatever is free.** The host evicts every body not called since the last pass whenever the JS heap holds over half of the meter's limit. That limit is what the page budget leaves the scripts (`page_heap` minus the page's ledger), not the budget itself. On Home Assistant the JS heap is 50 to 89 % of it at every check from the floor up to `page_heap` 34 MB, where the meter still has 11 to 14 MB of room. From 36 MB fewer checks evict (3 of 12), and at 38 MB only one.
- **What it costs:** 638 bodies read on the first tap after load at 125 entities and 854 at 500, against 153 and 246 when nothing is evicted. That is 485 and 608 more reads, about **+19 and +24 ms per tap** on the P4, and +15 and +20 ms per push (383 and 501 reads against 4 and 8).
- **What it buys:** the peak. Wherever an option stops evicting, the device peak rises to 24.09 MB (125 entities) and 25.18 MB (500), against 22.81 and 23.71 MB today. There is no setting that keeps the peak and drops the reads: they trade against each other.
- **The P4 board does not set a `page_heap` for this page.** `p4-function-ev-real` takes `Config::default()` apart from the panel size: `page_heap` 9 MB (and 512 KB per script, which the yardstick raises to 2 MB). Home Assistant does not load there: at 500 entities the page stopped out of memory at 39 nodes, and the 125-entity run gave no result in an hour. The rows below run at the floors (24 and 24.5 MB) and above them.
- **No trigger tied to headroom alone keeps the floor and halves the reads at the floor.** A fixed margin keeps the floor only from 4 MB up, which is this page's tap burst, and reads as today at the floor. Evicting when a script's write is refused keeps the floor under every setting tried, and cuts the reads at the floor by 29 % (125) and 9 % (500). Both cut the reads by 71 to 76 % from 2 MB above the floor. So nothing was built then ([Options](#options-on-the-same-runs)); the owner then chose the 4 MB margin with a 26 MB `page_heap` ([Built](#built-evict-when-room-is-short-2026-12-08)).
- **Decisions for the owner before any build:** which `page_heap` Home Assistant gets on the P4, and whether 20 to 25 ms per tap is worth 1.3 to 1.5 MB of peak.

### Measurement

- **Setup.** Home Assistant yardstick as in docs/js/ha-fit.md, "The charge closer to the bytes": `measure` with `ha-fit-native-intl,ha-fit-shadow-dom,ha-fit-record-atoms`, wasm32 with NDEBUG, `--methods store,intl,idb,strips`, the 125 and 500 entity tapes, a primed store copied for each run, Node 26 in a Linux container. Each run is one `ha-fit-run` at a fixed `page_heap`, judged by the search's checks against the uncapped run (nodes, elements, states, cards, the push, the dialog, refused 0, problems 0).
- **The trigger was switched and traced by a temporary patch,** not merged: local commit `b6aa553` (`HA_FIT_EVICT` picks the rule, `HA_FIT_EVICT_TRACE` prints each check and each eviction). Per check it gives the engine clock, the JS heap, the meter's limit, the bodies evicted and the body reads so far.
- **Two kinds of room** at each check:
  - *meter room* is the meter's limit minus the JS heap: the room the ledger says the page has left;
  - *real room* is `page_heap` minus the allocator's live bytes without the strip cache. Those live bytes include the engine's fixed part, which `page_heap` does not hold, so real room is the lower bound.
- **Meter room overstates what a write can use.** The page side also holds back the scripts' slack (`js_slack`, 1 MB here). A write was refused with 2.2 MB of meter room showing.
- **Time is the engine clock,** with instant replies. Checks run every 15 s of it while JS runs (`GC_MS` is 10 s; the clock jumps between timers). The load runs 150 s, the push 30 s and the tap 10 s.
- **Reads per tap are for the first tap after load.** The 153 and 246 reads without eviction are first reads of the dialog's code, which no trigger removes. A second tap with nothing evicted would read less than that; it is not measured.

### Today's trigger, by `page_heap`

| `page_heap` (MB) | entities | checks that evict | bodies evicted: load / push / tap | reads: load / push / tap | device peak | meter room at the checks | real room at the checks |
|---|---|---|---|---|---|---|---|
| 24 (floor) | 125 | 12 of 12 | 10 978 / 382 / 33 | 3 903 / 383 / 638 | 22.81 | 2.1–3.9 | 2.9–4.5 |
| 28 | 125 | 12 of 12 | same | same | 22.85 | 6.0–7.8 | 6.9–8.4 |
| 34 | 125 | 12 of 12 | same | 3 902 / 382 / 638 | 22.76 | 12.1–13.9 | 13.0–14.5 |
| 36 | 125 | 3 of 12 | 10 931 / 0 / 29 | 3 858 / 369 / 552 | 22.81 | 14.1–15.9 | 14.9–16.5 |
| 38 | 125 | 1 of 12 | 0 / 0 / 5 596 | 3 849 / 4 / 153 | 24.09 | 14.8–16.7 | 15.7–17.2 |
| 400 | 125 | 0 | 0 | 3 849 / 4 / 153 | 24.09 | — | — |
| 24.5 (floor) | 500 | 12 of 12 | 10 996 / 500 / 59 | 3 916 / 501 / 854 | 23.71 | 1.8–3.8 | 2.6–4.4 |
| 28 | 500 | 12 of 12 | same | same | 23.72 | 5.3–7.3 | 6.1–7.9 |
| 34 | 500 | 12 of 12 | same | 3 915 / 501 / 854 | 23.71 | 11.3–13.3 | 12.1–14.0 |
| 36 | 500 | 3 of 12 | 10 950 / 0 / 57 | 3 872 / 490 / 665 | 23.74 | 13.3–15.3 | 14.1–16.0 |
| 38 | 500 | 1 of 12 | 0 / 0 / 5 588 | 3 861 / 9 / 246 | 25.17 | 13.9–16.1 | 14.7–16.7 |
| 400 | 500 | 0 | 0 | 3 862 / 8 / 246 | 25.17 | — | — |

MB; device peak with ESP-IDF's per-block cost. Every `page_heap` from 24 to 28 MB in 0.5 MB steps gives the same counts as 24 and 28. At 9 MB the page fails (above).

- **When the checks evict:** the first two, at 30 and 45 s, drop 5 629 and 5 303 bodies (125 entities). Those are bodies that were read and never called since, the load's leftovers. Seven more during the load drop 4 to 10 each, two during the push drop 9 and 373, and one in the tap drops 33 (59 at 500 entities).
- **The push and the tap read again what the checks dropped:** 379 and 493 extra reads per push, 485 and 608 per tap.
- **The JS heap at the checks** is 78 to 89 % of the limit at the floor, 64 to 73 % at 28 MB and 50 to 57 % at 34 MB. Half the limit is crossed until the limit passes about twice the 15 MB heap: `page_heap` 36 to 38 MB on this page.
- **The J2 corpus never crosses it.** The four items (dashboard, Tasmota, ESPHome, htmx) ran the lazy soak (`cargo test -p embedded-browser-js --release --features js-lazy-functions,js-lazy-record-atoms,js-intl,js-modules,js-web-components,js-shadow-dom soak`, five periods of six minutes, the P4's `Config::default()`, a 64-bit host). Over 558 checks the JS heap held at most 7.8 % of the limit (htmx, 0.70 of 9.0 MB); none evicted and the core never asked for a collection. The S3 builds without lazy bodies. CI's `js-soak` job runs default features, so it does not evict at all.

### Options on the same runs

Each cell is the first tap's reads and the device peak (MB) for a run that passes every check; "fail" is a run that does not, either short of nodes or with a refused write. Runs below a floor that gave no result within 20 to 45 minutes count as fails.

| rule | 125: floor | 125: tap reads, peak at 24 / 24.5 / 25 / 25.5 / 26 / 28 MB | 500: floor | 500: tap reads, peak at 24.5 / 25 / 25.5 / 26 / 26.5 / 28 MB |
|---|---|---|---|---|
| **today:** JS heap over half the limit | 24 | 638 / 638 / 638 / 638 / 638 / 638; 22.81–22.86 | 24.5 | 854 at every cap; 23.71–23.73 |
| no periodic eviction (out of memory only) | fails at 24.5, passes at 26 | fail / fail / — / — / 153 / 153; 24.09 | fails at 25, passes at 26 | fail / fail / — / 246 / — / 246; 25.17 |
| meter room under 3 MB | 24, but fails at 24.5 | 552 / fail / — / — / 153 / 153 | fails at 25, passes at 26 | fail / fail / — / 246 / — / 246 |
| **meter room under 4 MB** | 24 | 638 / 552 / 552 / 215 / 153 / 153; 22.81 → 24.09 | 24.5 | 854 / 665 / 665 / 338 / 246 / 246; 23.71 → 25.18 |
| meter room under 5 MB | 24 | 638 / 638 / 638 / 552 / 552 / 153 (215 at 26.5) | 24.5 | 854 / 854 / 854 / 665 / 665 / 246 (338 at 27) |
| meter room under a quarter of the limit | 24 | 638 / 638 / 552 / 552 / 552 / 153 (215 at 26.5) | 24.5 | 854 / 854 / 854 / 665 / 665 / 246 (665 at 27) |
| meter room under a third of the limit | 24 | 638 at every cap to 27, 552 at 27.5 and 28 | 24.5 | 854 at every cap to 28 |
| **evict every idle body when a write is refused**, no periodic eviction | 24 (23.5 fails) | 456 / 264 / — / 153 / 153 / 153; 23.49, 23.87, then 24.09 | 24.5 (24 fails) | 780 / 803 / 468 / 246 / — / 246; 24.06, 24.15, 24.42, then 25.18 |
| the same, with periodic eviction under 1 MB, 2 MB or an eighth of the limit of meter room | 24 | 456 / 264 / 249 / — / 153 / 153 | 24.5 | 780 / 803 / 468 / 246 / — / 246 |
| evict bodies not called since the last check when a write is refused | fails at 24.5, passes at 26 | fail / fail / — / — / 153 / 153 | fails at 25, passes at 26 | fail / fail / — / 246 / — / 246 |

- **A periodic margin keeps the floor only from 4 MB of meter room up.** 3 MB passes at 24 MB and fails at 24.5 (125 entities), and fails at 24.5 and 25 at 500. When the margin guesses wrong the page does not get slower: it comes up short (a write refused in the tap, 5 450 nodes instead of 5 996). The lower edge is this page's tap: the meter's limit falls 1.7 to 1.8 MB in one tick when the dialog opens, plus the 1 MB of slack. Margins above 4 MB, or relative ones, move the cut to higher caps without changing the floor.
- **Evicting on a refused write holds both floors under every periodic setting it was paired with.** When a write is refused, the host already retries once after a collection (`table::retrying`). Evicting every idle body before that collection gave the write its room: 11 060 to 11 241 bodies at once, at the tap, the only refusal in each run. A wrong guess here costs reads, not nodes. Evicting only the bodies not called since the last check is not enough: with no periodic check their `called` flags never age, the first refusal drops almost nothing and the write fails again.
- **P4 time per tap** (40 µs per body): today 25.5 ms (125) and 34.2 ms (500) at every cap up to 34 MB. With eviction on refusal, 18.2 and 31.2 ms at the floor and 6.1 and 9.8 ms from 2 MB above it; with a 4 MB margin, as today at the floor and the same 6.1 and 9.8 ms from 26 and 26.5 MB.
- **Peak:** every rule that stops evicting reaches the uncapped peak, 24.09 and 25.18 MB with the per-block cost, 1.3 and 1.5 MB above today's. Eviction on refusal also raises the peak at the floor, by 0.68 MB (125) and 0.35 MB (500): the bodies stay until the tap's write is refused. The page stays within `page_heap` either way; the higher peak needs the board to give `page_heap` that room.

### Recommendation

- **Not built.** The step's condition was the floor within one 0.5 MB step of today and the reads per tap at least halved. At the P4's 9 MB the page does not load, and at the floors no rule halves the reads (best: 29 % and 9 %).
- **The mechanism to propose is eviction on a refused write,** with the out-of-memory evict-all kept as the last resort. It ties eviction to the page's budget actually running out. It held the floor under every setting tried, and a wrong guess costs reads, not a short page. It is not ready to build as measured:
  - **It evicts inside a native call** (the refused write's retry), with QuickJS frames on the stack. Today the engine evicts only at the host's points between entries ([Correctness](#correctness)). The pins (ADR 0018, amendment 2026-12-04) cover running and suspended frames. The stressed fork builds already evict at every interrupt poll inside running code, also with `QJS_LAZY_RECORD_ATOMS` (docs/js/code-to-store.md). Even so, this is a new eviction point and needs the owner's amendment to ADR 0018.
  - **It drops every idle body** (about 11 100) per refusal. Dropping only the cold ones needs a fork pass that ages the `called` flags without evicting; the periodic check would then only age them.
  - **Its cost moves to the next interaction,** which this scenario (one tap) does not contain.
- **A periodic margin alone is not recommended:** its safe size is set by one page's burst, and a wrong one breaks the page instead of slowing it.
- **Either way, the gain depends on `page_heap`:** it appears only from about 2 MB above the page's floor. It costs the 1.3 to 1.5 MB of peak that today's eviction keeps off.

### Built: evict when room is short (2026-12-08)

The owner chose the 4 MB margin, with a quarter of the limit as the floor for small heaps, and a `page_heap` of 26 MB for the P4 (docs/plat/firmware-size.md, "P4 page budget"). The host's rule is now `limit − JS heap < min(4 MB, limit / 4)` (`cold_eviction_due`, ADR 0018 amendment 2026-12-08); out of memory still evicts every idle body. A pass under the new rule implies one under the old (room under a quarter means the heap is over three quarters), so a page that never crossed half the limit, such as the J2 corpus and everything on the S3, behaves as before.

Rerun on `a1ff6f0` (#153) with the rule built, as in [Measurement](#measurement) but without the trace patch (counts from the `pressure` lines), the old rule built from `a1ff6f0` alongside. MB; reads are load / push / first tap; device peak with the per-block cost.

| entities | `page_heap` | old rule: reads, peak | new rule: reads, peak | new: passes that evict |
|---|---|---|---|---|
| 125 | 24 (floor) | 3 903 / 383 / 638, 22.85 | same | 12 |
| 125 | 24.5, 25 | | 3 859 / 370 / 552, 22.89 | 3 |
| 125 | 25.5 | | 3 849 / 4 / 215, 24.01 | 2 |
| 125 | **26** | 3 903 / 383 / 638, 22.85 | **3 849 / 4 / 153, 24.09** | 1 (5 596 bodies; the tap reads none of them again) |
| 125 | 28, 400 | 400: 3 849 / 4 / 153, 24.08 | 3 849 / 4 / 153, 24.09 | 0 |
| 500 | 24.5 (floor) | 3 916 / 501 / 854, 23.71 | same | 12 |
| 500 | 25, 25.5 | | 3 872 / 490 / 665, 23.77 | 3 |
| 500 | **26** | 3 916 / 501 / 854, 23.72 | **3 862 / 9 / 338, 25.05** | 2 |
| 500 | 26.5 to 28 | | 3 862 / 8 / 246, 25.17 | 1 |
| 500 | 400 | 3 862 / 8 / 246, 25.17 | 3 862 / 8 / 246, 25.17 | 0 |

- **Floors unchanged:** 24 and 24.5 MB pass every check under both rules (nodes 5 996 and 6 170, refused 0, problems 0). One step below, 23.5 and 24 MB, both rules fail the same way (5 739 and 4 567 nodes): the floors did not move.
- **At the P4's 26 MB:** a push reads 4 / 9 bodies instead of 383 / 501, and a tap 153 / 338 instead of 638 / 854: about 6 and 14 ms on the P4 (40 µs a body) instead of 26 and 34. At 500 entities the tap's last 92 reads go only from 26.5 MB.
- **The price is the peak:** 24.09 / 25.05 MB instead of 22.85 / 23.72, within the 26 MB budget and the P4's 29.39 MB free.
- **Only the first push and tap are measured.** Passes still evict at 26 MB (1 and 2), so a later interaction may read bodies again; the tape has one tap.
- **With #154** (measured-bytes check, ADR 0026, 0030) merged in locally, the runs at the floors, 26 and 400 MB give the same counts and peaks.
- **J2 corpus, `js-soak`, `heap-cap`:** unchanged; CI's jobs pass, and by the implication above none of them evicts under the new rule where it did not before (0 of 558 checks crossed even half the limit).

## Correctness

| suite | stock | lazy build | forced (`QJS_LAZY_FORCE`) | stressed (`QJS_LAZY_STRESS`) |
|---|---|---|---|---|
| QuickJS-ng `tests.conf` (86 files) | 0 errors | 0 | 0 | 0 |
| test262 fast subset (81 192 runs) | 52 known errors | 52 | 52 | 52 |
| lazy activity in test262 | — | — | 1.74 M headers, 416 k loads | 449 k loads, 36 k evictions |

- **Forced:** every script and module compile goes through the lazy writer and reader, the blob in a copy. **Stressed:** also evicts every idle body at each GC and interrupt poll (every 10 000 operations). Only this test build evicts inside a GC; the engine evicts at the host's safe points, with no QuickJS code on the C stack. A function being written is pinned ([Pins](#pins)), since writing its constant pool can load nested bodies and so run a GC.
- **Found and fixed by the forced test262 run:** a body read on a call from another realm was built in the caller's realm; template objects read from bytecode kept a writable `length` (a stock reader gap the parser does not have).
- **Our tests:** `cargo test -p embedded-browser-js` with and without the feature on the final head (114 and 194 tests, with modules and custom elements merged): with it, the host's corpus tests (dashboard, htmx, Tasmota, ESPHome, fetched) run lazily through the real host and native DOM; the 32-bit bench above runs the same four through the M0 stub-DOM harness. 17 tests in `lazy.rs` then (18 since the pins: generator and async bodies go once no frame is left, and are read again on the next call): closures and `var` capture across eviction, generators and async functions (also suspended across an eviction), direct eval, private fields, modules, stack-trace positions, `toString` with and without kept source, template identity across eviction, an unavailable body, a body that does not fit the meter, the deadline across slow reads, read-time credit on a hand-moved clock (only successful reads, at most the budget), the hook asking the meter before copying a blob, reloading an evicted wrapper under a tight meter, and cyclic garbage collected before the limit with a large blob charged (failed before the pacer counted the blob as outside QuickJS's heap).
- **Rerun:** build `run-test262` from the fork with `-DQJS_LAZY_FUNCTIONS [-DQJS_LAZY_FORCE [-DQJS_LAZY_STRESS]]` and run `run-test262 -c tests.conf` and `run-test262 -m -c test262.conf -c test262-fast.conf -a` (`git submodule update --init test262` in the fork; its `.gitmodules` says `update = none`, so a recursive clone skips it). `QJS_LAZY_STATS=1` prints each runtime's counts in forced builds.

## Open

- ~~**Blob on flash or SD.**~~ Built (`js-store`): j2-design section 21. A load reads only the function's own body; the blob is pinned in the store, every read checked; a failed read stops the page's scripts and drops the entry, so the next load compiles again; the same entry serves later loads.
- **Header size.** About 100 B per function created but never called; moving the debug fields (28 B) out of the header would cut it.
- **Lazy atoms.** The blob's atom table stays whole while any of its functions lives (about 0.3 MiB of HA's atoms belong only to functions that never run).
- **P4 time** in QEMU, and H1.
- **S3:** off; 9.6 KB of the 140 KB left.
