# Compact arenas: QuickJS's small blocks without a header

Date: 2026-12-03. Design: [ADR 0021](../adr/0021-compact-arenas.md). Code: the lhns/quickjs-ng fork (`QJS_COMPACT_ARENA`, branch `js-arena`), the lhns/rquickjs fork (`rquickjs-sys` feature `compact-arena`), and `crates/embedded-browser-js` (feature `js-compact-arena`, on with `js-lazy-functions`).

## Short answer

- **Home Assistant, all methods composed, priced with TLSF (device column):**
  - 125 entities: peak 28.45 → **27.16 MB**, at rest 28.10 → **26.82 MB** (−1.29 MB); smallest passing `page_heap` 31.5 → 30.5 MB.
  - 500 entities: peak 29.73 → **28.38 MB**, at rest 29.33 → **27.97 MB** (−1.35 MB); smallest passing `page_heap` 33 → 31.5 MB.
  - At 500 entities the page is now 1.2 MB under the 29.6 MB line at its peak, where it was 0.1 MB over.
- **Less than the 1.7 MB estimate:** strings, BigInts and modules still need a 4-byte `ref_count`, and GC objects keep their 8 bytes in the object. What goes is the header on everything else and the rounding it caused.
- **J2 corpus:** peaks −16 KB (dashboard), +3 KB (Tasmota), −17 KB (ESPHome), −74 KB (htmx) on wasm32; on the P4 in QEMU, dashboard −15 KB and htmx −110 KB.
- **Speed:** on par. P4 in QEMU: compiling −1.0 to −1.6 %, htmx's and the dashboard's event phases +1.3 to +1.7 % (instruction counts). x86_64 callgrind: −2.1 % on an allocation-heavy script, −0.8 % compiling htmx, +0.4 % on QuickJS's `test_builtin.js`. P4 flash +1.4 KB.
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
| custom dashboard | 310 425 / 294 758 B | 299 425 / 278 273 B |
| Tasmota | 387 096 / 390 265 B | 293 609 / 321 705 B |
| ESPHome v1 | 329 416 / 312 744 B | 297 200 / 284 280 B |
| htmx | 858 291 / 784 555 B | 746 603 / 675 715 B |

- Bodies read and headers are the same in both, and every item completes without errors. Tasmota ends 28 KB higher; not looked into (its peak is within 3 KB).

## Speed

- **Host (x86_64, gcc -O2, `NDEBUG`, `qjs` under callgrind, instructions):**

| workload | header arenas | compact arenas | change |
|---|---|---|---|
| allocation-heavy script (objects, strings, closures, JSON, `Map`) | 2 152 990 237 | 2 107 999 341 | −2.1 % |
| compiling htmx (52 KB) | 68 974 046 | 68 431 938 | −0.8 % |
| `tests/test_builtin.js` | 26 403 282 | 26 509 030 | +0.4 % |

- The first version looked a block up twice per free (its charge, then the free) through the 64-bit tree: +22 % on the allocation-heavy script. One lookup per call and the leaf cache took that back.
- **P4** (CI `cross-p4`: `js-bench` in QEMU with `-icount shift=0`, so a printed ms is a million guest instructions; this PR's run against the base branch's, `ha-fit` at 84f7584):

| | base | compact arenas | change |
|---|---|---|---|
| dashboard: compile / run / events | 1.9 / 0.8 / 60.8 | 1.8 / 0.8 / 61.6 | events +1.3 % |
| htmx: compile / run / events | 38.3 / 1.8 / 575.3 | 37.7 / 1.8 / 585.1 | compile −1.6 %, events +1.7 % |
| cold compile, 104 400 B | 92.7 | 91.8 | −1.0 % |
| bytecode load, 134 087 B | 5.5 | 5.5 | |
| dashboard peak / end | 299 598 / 279 193 B | 284 497 / 270 049 B | −15 / −9 KB |
| htmx peak / end | 870 643 / 738 667 B | 761 115 / 692 123 B | −110 / −47 KB |
| idle runtime | 151 664 B | 149 872 B | |

- The page speed suite stays within its 15 % gate. Flash: the P4 `js` image grows by 1 376 B.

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

## Rerun

- Fork tests: build `run-test262` from the fork with `-DQJS_COMPACT_ARENA -DQJS_LAZY_FUNCTIONS [-DQJS_LAZY_FORCE [-DQJS_LAZY_STRESS]]`, for ASan add `-fsanitize=address` and optionally `-DQJS_ARENA_ASAN`; run `run-test262 -c tests.conf` and `run-test262 -m -c test262.conf -c test262-fast.conf -a`. Run test262 from a Linux file system and glibc: over a Windows bind mount, and in an Alpine (musl) container, the totals varied between runs of the same build.
- HA: [ha-fit.md](ha-fit.md#rerun), with `--methods store,intl,idb,strips`.
