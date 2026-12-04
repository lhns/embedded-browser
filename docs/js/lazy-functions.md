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
3. **Eviction.** `JS_EvictFunctionBodies` drops bodies not called since the last pass that nothing pins (below). Constant pools stay. The host evicts at its periodic GC and before a GC the core asks for, when the JS heap holds over half its limit, and evicts every idle body on out of memory.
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
