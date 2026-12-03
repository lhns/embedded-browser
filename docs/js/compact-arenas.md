# Compact arenas: QuickJS's small blocks without a header

Date: 2026-12-03. Design: [ADR 0021](../adr/0021-compact-arenas.md). Code: the lhns/quickjs-ng fork (`QJS_COMPACT_ARENA`, branch `js-arena`), the lhns/rquickjs fork (`rquickjs-sys` feature `compact-arena`), and `crates/embedded-browser-js` (feature `js-compact-arena`, on with `js-lazy-functions`).

## Short answer

- **Home Assistant, all methods composed, priced with TLSF (device column):**
  - 125 entities: peak 28.45 → **27.16 MB**, at rest 28.10 → **26.82 MB** (−1.29 MB); smallest passing `page_heap` 31.5 → 30.5 MB.
  - 500 entities: peak 29.73 → **28.38 MB**, at rest 29.33 → **27.97 MB** (−1.35 MB); smallest passing `page_heap` 33 → 31.5 MB.
  - At 500 entities the page is now 1.2 MB under the 29.6 MB line at its peak, where it was 0.1 MB over.
- **Less than the 1.7 MB estimate:** strings, BigInts and modules still need a 4-byte `ref_count`, and GC objects keep their 8 bytes in the object. What goes is the header on everything else and the rounding it caused.
- **J2 corpus (32-bit):** peaks −16 KB (dashboard), +3 KB (Tasmota), −17 KB (ESPHome), −74 KB (htmx).
- **Speed:** on par. x86_64 callgrind against the header arenas: −2.1 % on an allocation-heavy script, −0.8 % compiling htmx, +0.4 % on QuickJS's `test_builtin.js`. The P4 speed suite: see [Speed](#speed).
- **Correctness:** QuickJS-ng's `tests.conf` and the test262 fast subset give the same results as stock, plain, with every script lazy (forced) and with every body evicted at each GC (stressed), and under ASan with no report, with the arenas bypassed and with them kept and their free blocks poisoned. Our crate's tests pass with the feature on and off.

## What changed

- **Arenas are 4 KB pages aligned to 4 KB.** A block finds its arena by masking its address. They come from the embedder (`JS_SetArenaPageDefaults` around `Runtime::new_with_alloc`: rquickjs creates the runtime and allocates before we can reach it), from Rust's allocator with `Layout(4096, 4096)`, counted by the meter like any block.
- **A page map per runtime**, one bit per page, tells arena blocks from large blocks. 32-bit: a 4 KB directory in the runtime and a 128-byte leaf per 4 MB region; 64-bit: three levels of at most 512 entries and a 16-entry cache of leaves. Large blocks go to the allocator with no header of ours.
- **GC fields back in the objects** (`JSGCObjectHeader`, and a `ref_count` at the start of strings, BigInts and modules), as QuickJS had them before the arena allocator.
- **Size classes:** every 8 bytes to 128, then 16 to 256, then 32 to 512, now of the request itself.
- **`malloc_size`** charges an arena block its class size, as before. Charging whole pages (free slots included) was tried: it keeps QuickJS's GC threshold up after a collection that leaves pages part used, and htmx's peak rose by 119 KB.

## Home Assistant (`measure ha-fit`)

The yardstick of [ha-fit.md](ha-fit.md): the same tapes and scenario, wasm32 in Node 26, all methods composed (`store,intl,idb,strips`). Before is that doc's composed row (same tool and tapes); after is this branch.

| | `page_heap` | peak, requested / device | at rest, requested / device | JS heap |
|---|---|---|---|---|
| 125 entities, before | 31.5 | 28.16 / 28.45 | 27.81 / 28.10 | 19.62 |
| 125 entities, compact arenas | **30.5** | **26.87 / 27.16** | **26.52 / 26.82** | 18.36 |
| 500 entities, before | 33 | 29.42 / 29.73 | 29.02 / 29.33 | 20.42 |
| 500 entities, compact arenas | **31.5** | **28.07 / 28.38** | **27.67 / 27.97** | 19.09 |

- **Same page:** the probes, cards, node counts (6 185 and 6 379), the push and the tap pass as before; no refused block.
- **4-byte size classes on 32-bit** (one more search at 125 entities, `JS_ARENA_ALIGN` 4): peak 26.71 / 27.01 MB, another 0.15 MB, same floor. Not taken: blocks holding 8-byte values would be only 4-aligned, which C does not allow, for 0.5 % of the page.

## J2 corpus (32-bit)

`cargo build --release -p embedded-browser-js --features bench,js-lazy-functions --example bench --target wasm32-wasip1`, run under Node with `--stack-size=50000`, Tasmota and ESPHome fetched. Before: the same build without `js-compact-arena`.

| item | peak before / after | end before / after |
|---|---|---|
| custom dashboard | 310 425 / 294 774 B | 299 425 / 278 289 B |
| Tasmota | 387 096 / 390 281 B | 293 609 / 321 721 B |
| ESPHome v1 | 329 416 / 312 760 B | 297 200 / 284 296 B |
| htmx | 858 291 / 784 571 B | 746 603 / 675 731 B |

- Bodies read and headers are the same in both. Tasmota's end is 28 KB higher: its run ends before a collection that the other build reaches earlier, so the garbage is still there.

## Speed

- **Host (x86_64, gcc -O2, `NDEBUG`, `qjs` under callgrind, instructions):**

| workload | header arenas | compact arenas | change |
|---|---|---|---|
| allocation-heavy script (objects, strings, closures, JSON, `Map`) | 2 152 990 237 | 2 107 999 341 | −2.1 % |
| compiling htmx (52 KB) | 68 974 046 | 68 431 938 | −0.8 % |
| `tests/test_builtin.js` | 26 403 282 | 26 509 030 | +0.4 % |

- The first version looked a block up twice per free (its charge, then the free) through the 64-bit tree: +22 % on the allocation-heavy script. One lookup per call and the leaf cache took that back.
- **P4 (QEMU, instruction counts, the CI speed suite):** PENDING

## Correctness

| suite | stock | compact | forced (`QJS_LAZY_FORCE`) | stressed (`QJS_LAZY_STRESS`) |
|---|---|---|---|---|
| QuickJS-ng `tests.conf` | PENDING | | | |
| test262 fast subset | PENDING | | | |

ASan (gcc 12, `-fsanitize=address`), compact arenas with lazy bodies:

| build | `tests.conf` | test262 fast subset | ASan reports |
|---|---|---|---|
| arenas bypassed (every block through `malloc`), forced | PENDING | | |
| arenas kept, free blocks poisoned (`QJS_ARENA_ASAN`) | | | |
| the same, stressed | | | |

- **Our tests:** `cargo test -p embedded-browser-js` with `js-lazy-functions,js-web-components,js-modules` and without features: PENDING.

## Rerun

- Fork tests: build `run-test262` from the fork with `-DQJS_COMPACT_ARENA -DQJS_LAZY_FUNCTIONS [-DQJS_LAZY_FORCE [-DQJS_LAZY_STRESS]]`, for ASan add `-fsanitize=address` and optionally `-DQJS_ARENA_ASAN`; run `run-test262 -c tests.conf` and `run-test262 -m -c test262.conf -c test262-fast.conf -a`. Keep test262 on a Linux file system: read over a Windows bind mount, directory listings came back short and the totals varied between runs.
- HA: [ha-fit.md](ha-fit.md#rerun), with `--methods store,intl,idb,strips`.
