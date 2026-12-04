# 0022. Compact arenas: QuickJS's small blocks without a header

Status: Proposed
Date: 2026-12-03

## Context
- **Owner decision (2026-12-03):** build the remaining memory savings, general for every site.
- **What is there:** QuickJS-ng (and our fork) serves every block up to 512 B from size-classed 4 KB arenas. Each block carries an 8-byte header: the block's index and size class (to find its arena), and the GC fields `ref_count`, type and mark, which upstream moved out of the objects into it. On Home Assistant's frontend that header is 2.49 MB of 327 000 small blocks, plus 0.61 MB of rounding to 8 (docs/js/ha-stock-real-host.md, allocator section).
- **The header has two jobs.** Finding the arena needs it because arenas come from `malloc` at any address. The GC fields need it only for refcounted structures (objects, functions, shapes, closure variables, strings, BigInts, modules); property arrays, bytecode, value arrays and the rest never use them.

## Decision
- **Arenas are pages:** 4 KB, aligned to 4 KB, from page functions the embedder gives QuickJS (`JS_SetArenaPageFunctions`, or `JS_SetArenaPageDefaults` for the runtimes a thread creates). A block finds its arena by masking its address; the arena's record sits at the start of the page.
- **Pages come from 16 KB chunks** in `embedded-browser-js`, each one allocation aligned to 4 KB, freed when all four pages are. ESP-IDF's TLSF serves an aligned request from a free block of the request plus the alignment and leaves the gap in front (up to 4 KB) to its free lists; page by page that left a hole beside every page, which only small blocks fill. The meter counts a chunk whole, and the pacer counts its pages not yet handed out as outside QuickJS's heap.
- **A page map** per runtime (one bit per page: on 32-bit a 4 KB directory in the runtime and 128-byte leaves; on 64-bit three small levels and a cache of leaves) tells arena blocks from large blocks, which go to the `JSMallocFunctions` allocator with no header of ours. Only a bit set for a page we hold counts, so page contents can never be mistaken for an arena: a script cannot forge one.
- **GC fields back in the objects,** as QuickJS kept them before the arena allocator: `JSGCObjectHeader` holds `ref_count`, type and mark again, and strings, BigInts and modules start with a `ref_count`. Objects and closure variables pack their own flags into the header's spare bytes, as upstream does, so a GC object costs what it cost with the block header.
- **Rejected:**
  - *a side table per arena for marks and types:* objects keep `ref_count` in the object either way, and the type and mark share a word with fields the objects already pack there; nothing to gain.
  - *a 4-byte header on 32-bit:* GC objects would pay 4 bytes more than now, non-GC blocks save only 4.
- **Behind a switch:** `QJS_COMPACT_ARENA` in the fork (rquickjs-sys feature `compact-arena`; `js-compact-arena` in `embedded-browser-js`, on with `js-lazy-functions`). Off, the C is the fork as before. Without page functions a runtime gives every block to its allocator, so another embedder keeps working.
- **Tests:** ASan builds (blocks through the system allocator, and with `QJS_ARENA_ASAN` the arenas kept with their free blocks poisoned), QuickJS-ng's `tests.conf` and the test262 fast subset, plain, forced lazy and stressed.

## Consequences
- **Measured** ([docs/js/compact-arenas.md](../js/compact-arenas.md)): Home Assistant composed, replayed through ESP-IDF's TLSF, −1.27 MB in use at 125 entities (peak 27.37 MB) and −1.33 MB at 500 (28.60 MB), and 1.3 MB less address space; smallest passing page budget 1 to 1.5 MB lower. Less than the 1.7 MB estimate: strings, BigInts and modules keep a 4-byte `ref_count`.
- **Small pages can grow:** a chunk stays while any of its pages is in use, and its free pages serve only arenas. On the J2 corpus Tasmota ends 106 KB larger (peak +15 KB, 4 %); the others are within ±15 KB or smaller. Its end heap keeps 25 arena pages under 10 % used, which hold 11 chunks with 18 free pages (72 KB); the remaining 28 KB is those sparse pages. No empty page or chunk is held. The fix would be in the fork's block placement (fill a class's fullest page first so sparse ones empty), not taken here.
- **Speed on par:** on the P4 in QEMU compiling is 1.1–1.3 % faster and event phases 1.3–1.7 % slower (instruction counts); x86_64 callgrind −2.1 % to +0.4 %, once each allocator call looks a block up only once. P4 flash +2.5 KB.
- **4-byte size classes on 32-bit** would save another 0.15 MB on Home Assistant; not taken, as blocks holding 8-byte values would then be only 4-aligned.
- The allocator's hot paths change: freeing reads the page map (two or three loads) instead of the header in front of the block.
- The fork carries one more patch to keep up to date: about 500 lines in `quickjs.c`, under `#ifdef QJS_COMPACT_ARENA` except small wrappers that report each block's charge.
- **Runtime creation:** rquickjs makes the runtime and allocates in it before the embedder can reach it, so the page functions come from per-thread defaults (`JS_SetArenaPageDefaults`), set around `Runtime::new_with_alloc`. A runtime made without them gives every block to its allocator.
