# Compact arenas: QuickJS's small blocks without a header

Date: 2026-12-03. Design: [ADR 0022](../adr/0022-compact-arenas.md). Code: the lhns/quickjs-ng fork (`QJS_COMPACT_ARENA`, branch `js-arena`), the lhns/rquickjs fork (`rquickjs-sys` feature `compact-arena`), and `crates/embedded-browser-js` (feature `js-compact-arena`, on with `js-lazy-functions`).

## Short answer

- **Home Assistant on the device's heap** (the run's every allocation replayed through ESP-IDF's own TLSF, [below](#device-replay-esp-idfs-tlsf)), all methods composed, same budget before and after:
  - 125 entities: in use at the peak 28.64 → **27.37 MB**, at rest 28.17 → **26.90 MB** (−1.27 MB); address space the heap needed 29.61 → **28.33 MB** (−1.28 MB).
  - 500 entities: peak 29.93 → **28.60 MB**, at rest 29.40 → **28.07 MB** (−1.33 MB); address space 30.66 → **29.40 MB** (−1.26 MB).
- **The yardstick** (requested bytes priced per block, the meter's view): 125 entities peak 28.45 → 27.18 MB, 500 entities 29.73 → 28.40 MB; smallest passing `page_heap` 31.5 → 30.5 and 33 → 31.5 MB. At 500 entities the page is 1.2 MB under the 29.6 MB line at its peak, where it was 0.1 MB over.
- **Pages come from 16 KB chunks.** The first version asked for each 4 KB page aligned to 4 KB. TLSF serves that from a free block of twice the size and leaves a hole of up to 4 KB in front, which only small blocks can fill. Replayed, Home Assistant then needed 39.4 MB of address space for 26.9 MB in use: more than the P4's 32 MB of PSRAM.
- **Less than the 1.7 MB estimate:** strings, BigInts and modules still need a 4-byte `ref_count`, and GC objects keep their 8 bytes in the object. What goes is the header on everything else and the rounding it caused.
- **J2 corpus (wasm32):** peaks −5 KB (dashboard), +15 KB (Tasmota), −9 KB (ESPHome), −58 KB (htmx). Tasmota ends 106 KB higher: sparse arena pages hold part-used chunks (below).
- **Speed:** on par. P4 in QEMU: compiling −1.1 to −1.3 %, htmx's and the dashboard's event phases +1.3 to +1.7 % (instruction counts). x86_64 callgrind: −2.1 % on an allocation-heavy script, −0.8 % compiling htmx, +0.4 % on QuickJS's `test_builtin.js`. P4 flash +2.5 KB.
- **Correctness:** QuickJS-ng's `tests.conf` and the test262 fast subset give the same results as stock, plain, with every script lazy (forced) and with every body evicted at each GC (stressed), and under ASan with no report, with the arenas bypassed and with them kept and their free blocks poisoned. Our crate's tests pass with the feature on and off.

## What changed

- **Arenas are 4 KB pages aligned to 4 KB.** A block finds its arena by masking its address. They come from the embedder (`JS_SetArenaPageDefaults` around `Runtime::new_with_alloc`: rquickjs creates the runtime and allocates before we can reach it).
- **`embedded-browser-js` carves the pages from chunks** of 4 pages (16 KB), one allocation aligned to 4 KB each, and frees a chunk when all its pages are free. The meter counts a chunk whole; the collector's pacer counts its pages not yet handed out as outside QuickJS's heap, like a lazy script's blob. A debug assertion and a test check that a runtime got its pages before its first context.
- **A page map per runtime**, one bit per page, tells arena blocks from large blocks. 32-bit: a 4 KB directory in the runtime and a 128-byte leaf per 4 MB region; 64-bit: three levels of at most 512 entries and a 16-entry cache of leaves. Large blocks go to the allocator with no header of ours.
- **GC fields back in the objects** (`JSGCObjectHeader`, and a `ref_count` at the start of strings, BigInts and modules), as QuickJS had them before the arena allocator.
- **Size classes:** every 8 bytes to 128, then 16 to 256, then 32 to 512, now of the request itself.
- **`malloc_size`** charges an arena block its class size, as before. Charging whole pages (free slots included) was tried: it keeps QuickJS's GC threshold up after a collection that leaves pages part used, and htmx's peak rose by 119 KB.

## Home Assistant (`measure ha-fit`)

The yardstick of [ha-fit.md](ha-fit.md): the same tapes and scenario, wasm32 in Node 26, all methods composed (`store,intl,idb,strips`). Before is that doc's composed row (same tool and tapes); after is this branch.

| | `page_heap` | peak, requested / device | at rest, requested / device | JS heap |
|---|---|---|---|---|
| 125 entities, before | 31.5 | 28.16 / 28.45 | 27.81 / 28.10 | 19.62 |
| 125 entities, compact arenas | **30.5** | **26.89 / 27.18** | **26.56 / 26.84** | 18.35 |
| 500 entities, before | 33 | 29.42 / 29.73 | 29.02 / 29.33 | 20.42 |
| 500 entities, compact arenas | **31.5** | **28.10 / 28.40** | **27.70 / 28.00** | 19.08 |

- **Same page:** the probes, cards, node counts, the push and the tap pass as before; no refused block.
- The "device" column prices each live block as TLSF would, but not the holes between blocks: the replay below does.

## Device replay (ESP-IDF's TLSF)

`HA_FIT_ALLOC_TRACE=<file>` makes `ha-fit-run` record every block taken and returned between the harness's setup and the heap at rest. `tools/measure/tlsf_replay.c` replays the record through ESP-IDF 5.5's TLSF (espressif/tlsf at 2867f68, built with `-m32`), calling it as Rust's allocator on riscv32-espidf does: `malloc` and `realloc` for alignments up to 4, else `posix_memalign` and, for `realloc`, allocate, copy and free. One traced run per build at the same budget (31.5 MB at 125 entities, 33 MB at 500), all methods composed; before is the same tree without `js-compact-arena`.

| | in use at rest / peak | address space (high-water) | free holes below it |
|---|---|---|---|
| 125, before (header arenas) | 28.17 / 28.64 MB | 29.61 MB | 1.12 MB |
| 125, pages aligned one by one (first version) | 26.89 / 27.35 | **39.36** | 12.41 |
| 125, pages from 16 KB chunks | **26.90 / 27.37** | **28.33** | 1.38 |
| 500, before | 29.40 / 29.93 | 30.66 | 1.08 |
| 500, pages aligned one by one | 28.04 / 28.57 | **40.75** | 12.27 |
| 500, pages from 16 KB chunks | **28.07 / 28.60** | **29.40** | 1.03 |

- **"In use"** is TLSF's own count: each block's size and 4-byte header, and a chunk whole while any of its pages is in use.
- **Chunk size,** modelled on the same trace at 125 / 500 entities (address space): 2 pages 30.15 / 31.07 MB, **4 pages 28.17 / 29.40**, 8 pages 28.23 / 29.35, 16 pages 28.14 / 29.15; one page of slack in an unaligned chunk instead of the alignment costs 0.2–0.3 MB more. 16 pages keeps free pages that large blocks cannot use: a test heap of cyclic garbage and 4 KB strings ran out of memory, and with 8, small pages ended up to 120 KB larger (the J2 corpus). 4 keeps none on Home Assistant.
- **4-byte size classes on 32-bit** (one more search at 125 entities, `JS_ARENA_ALIGN` 4): peak 26.71 / 27.01 MB, another 0.15 MB, same floor. Not taken: blocks holding 8-byte values would be only 4-aligned, which C does not allow, for 0.5 % of the page.

## J2 corpus (32-bit)

`cargo build --release -p embedded-browser-js --features bench,js-lazy-functions --example bench --target wasm32-wasip1`, run under Node with `--stack-size=50000`, Tasmota and ESPHome fetched. Before: the same build without `js-compact-arena`.

| item | peak before / after | end before / after |
|---|---|---|
| custom dashboard | 310 425 / 305 281 B | 299 425 / 286 097 B |
| Tasmota | 387 096 / 402 025 B | 293 609 / 399 129 B |
| ESPHome v1 | 329 416 / 320 520 B | 297 200 / 300 288 B |
| htmx | 858 291 / 799 987 B | 746 603 / 748 675 B |

- Bodies read and headers are the same in both, and every item completes without errors.
- **Tasmota ends 106 KB higher** (aligned pages one by one: +28 KB; 8-page chunks: +122 KB); its peak is 15 KB (4 %) higher. With header arenas its heap drops 94 KB from the peak by the end; with chunks it stays. The cause, counted at the end after the GC:
  - **Sparse pages:** 25 of its 162 arena pages are less than 10 % used (the dashboard: 8 of 151), each held by a few live blocks of one size class; QuickJS returns every empty page (none is held empty).
  - **Part-used chunks:** those pages keep 11 of its 45 chunks alive with 18 free pages between them (72 KB; dashboard 1, ESPHome 3, htmx 17). No chunk is held empty: one is freed with its last page. A free page serves the next arena page, never a large block; a part-used chunk holds at most 3.
  - The rest (+28 KB) is the sparse pages themselves, as with pages one by one.
  - Not fixed: the pool cannot return part of a chunk, and the lever is where the fork places blocks (filling the fullest page of a class so sparse ones empty), a change to the allocator's hot path with its own ASan and speed runs. A follow-up if a small page's end heap matters; the J2 caps in CI pass.

## Speed

- **Host (x86_64, gcc -O2, `NDEBUG`, `qjs` under callgrind, instructions):**

| workload | header arenas | compact arenas | change |
|---|---|---|---|
| allocation-heavy script (objects, strings, closures, JSON, `Map`) | 2 152 990 237 | 2 107 999 341 | −2.1 % |
| compiling htmx (52 KB) | 68 974 046 | 68 431 938 | −0.8 % |
| `tests/test_builtin.js` | 26 403 282 | 26 509 030 | +0.4 % |

- The first version looked a block up twice per free (its charge, then the free) through the 64-bit tree: +22 % on the allocation-heavy script. One lookup per call and the leaf cache took that back.
- **P4** (CI `cross-p4`: `js-bench` in QEMU with `-icount shift=0`, so a printed ms is a million guest instructions; the PR at 7dae2df merged into `main` at 47486da, against `main`'s own run there):

| | base | compact arenas | change |
|---|---|---|---|
| dashboard: compile / run / events | 1.9 / 0.8 / 60.8 | 1.8 / 0.8 / 61.6 | events +1.3 % |
| htmx: compile / run / events | 38.3 / 1.8 / 575.3 | 37.8 / 1.8 / 585.3 | compile −1.3 %, events +1.7 % |
| cold compile, 104 400 B | 92.7 | 91.7 | −1.1 % |
| bytecode load, 134 087 B | 5.5 | 5.5 | |
| dashboard peak / end | 299 598 / 279 193 B | 272 585 / 269 689 B | −27 / −10 KB |
| htmx peak / end | 870 643 / 738 667 B | 798 195 / 732 275 B | −72 / −6 KB |
| idle runtime | 151 664 B | 149 680 B | |

- The page speed suite stays within its 15 % gate. Flash: the P4 `js` image grows by 2 480 B.

## Correctness

| suite | stock | compact | forced (`QJS_LAZY_FORCE`) | stressed (`QJS_LAZY_STRESS`) |
|---|---|---|---|---|
| QuickJS-ng `tests.conf` (x86_64 / i686) | 0 errors / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| test262 fast subset, 81 192 runs (x86_64 / i686) | 52 known errors / 52 | 52 / 52 | 52 / 52 | 52 / 52 |

- gcc 12 on Debian, `-O2`; i686 with `-m32`, which takes the 32-bit page map. "Compact", "forced" and "stressed" are compact arenas with lazy bodies (`QJS_LAZY_FUNCTIONS`); lazy bodies alone also give 52. The 52 errors are the same 37 test files in every build.
- `run-test262` makes its runtimes with `JS_NewRuntime`, so the arenas use the default system pages.

ASan (gcc 12, `-fsanitize=address -O1`), compact arenas with lazy bodies:

| build | `tests.conf` | test262 fast subset | ASan reports |
|---|---|---|---|
| arenas bypassed (every block through `malloc`), forced | 0 errors | 52 known errors | 0 |
| arenas kept, free blocks poisoned (`QJS_ARENA_ASAN`) | 0 | 52 | 0 |
| the same, forced and stressed | 0 | 52 | 0 |

- **Our tests:** `cargo test -p embedded-browser-js` with `js-lazy-functions,js-web-components,js-modules` (229 tests) and without features (137) pass; clippy is clean.

## Block placement: refuted

Follow-up named in ADR 0022: place each new small block in the fullest page of its size class, so sparse pages empty out and whole chunks can be freed. Built in the fork (lhns/quickjs-ng branch `arena-placement`, `d06cb7c`, and its second version `79c3fff`; not merged).

- **Home Assistant:** the TLSF peak and rest did not move: 25.17 / 24.92 MB at 125 entities, 26.32 / 25.90 MB at 500.
- **J2 corpus:** every page grew by 2 176 B.
- **Why:** the free slots appear from GC frees after the last allocation, when there is nothing left to place.
- **HA breakdown:** free pages in part-used chunks of at most 12 KB; free blocks of 1.13 MB at 125 entities, spread over about 30 size classes, about 0.8 MB of them in pages at least 25 % used; about 0.33 MB of page headers and rounding.
- **Tasmota:** ends 105.5 KB above stock, of which 72 KB is free pages in part-used chunks.

Block placement cannot reduce the slack; it is not pursued.

## Rerun

- Fork tests: build `run-test262` from the fork with `-DQJS_COMPACT_ARENA -DQJS_LAZY_FUNCTIONS [-DQJS_LAZY_FORCE [-DQJS_LAZY_STRESS]]`, for ASan add `-fsanitize=address` and optionally `-DQJS_ARENA_ASAN`; run `run-test262 -c tests.conf` and `run-test262 -m -c test262.conf -c test262-fast.conf -a`. Run test262 from a Linux file system and glibc: over a Windows bind mount, and in an Alpine (musl) container, the totals varied between runs of the same build.
- HA: [ha-fit.md](ha-fit.md#rerun), with `--methods store,intl,idb,strips`.
- Device replay: `HA_FIT_DATA=<w> HA_FIT_ALLOC_TRACE=/data/t.bin node tools/measure/wasi-run.mjs <w>/m.wasm ha-fit-run --tape /data/e125.tape --tokens /data/tokens.json --store /data/s --page-heap-mb 31.5 --methods store,intl,idb,strips` on a store primed by one uncapped run, then `replay <w>/t.bin` (build in `tools/measure/tlsf_replay.c`).
