# Code to the store: a lazy function is a stub plus a record

Date: 2026-12-04. Status: chunk 1 built and measured ([below](#chunk-1-built-and-measured)); chunk 3 built behind its flag, on for the P4 boards since 2026-12-07 by owner decision ([below](#chunk-3-built-and-measured)); chunk 2 built and parked (branch `function-record-2-parked`), with measured bounds. Decision: [ADR 0025](../adr/0025-function-stub-and-record.md), which extends ADR 0018.

**Owner's goal:** less in RAM and more on the SD card, for every site, through **one storage layer**: the compiled-code store of j2-design section 21, SD then flash (ADR 0024, PR #117). No mapped partition and no second path. This replaces design C of [flash-code.md](flash-code.md) (ROM atoms and strings in a mapped partition).

**Owner's decision (2026-12-04):** one generic mechanism, not a solution per item. A function keeps a minimal resident **stub**. Everything else is its **record**, which is rebuilt from the store on load and given back on eviction.
- Lean headers (1), pool entries with nested headers (2b + 4b) and atoms only the code uses (3) all become "what the record owns".
- Two items stay separate and are built in parallel:
  - **2a**, a template's raw strings shared with its cooked strings at creation (worker branch `template-raw-share`);
  - **4a**, a pin count, so any live frame (running or suspended) pins its function's record (worker branch `evict-suspendable`).

**Inputs:**
- [flash-code.md](flash-code.md): the code census (chunk 0) and the kill rule;
- [ha-fit.md](ha-fit.md): the yardstick and "Code census (measured)";
- [lazy-functions.md](lazy-functions.md) and ADR 0018;
- [compact-arenas.md](compact-arenas.md): arena classes and the TLSF replay;
- j2-design.md section 21 (the store);
- the fork's `quickjs.c` at the census pin (`lhns/quickjs-ng` `code-census`, `4e9bf70`) and the pin count on `evict-suspendable`.

## Short answer

- **The rule.** The stub keeps three kinds of field:
  - what creating a closure reads, so a function expression never reads the card;
  - what finds the record and any kept object again;
  - eviction's bookkeeping.

  Everything else is the record: built at load, given back at eviction. The stub is **56 B** on 32-bit instead of 104, plus 8 B per closure variable.
- **Identity.** At eviction the record may drop:
  - **primitives always**;
  - **an object only if nothing else holds it**: a reference count of 1 (the pool's own), no weak reference, and for a nested header also no pin and nothing kept in its own pool, recursively.

  A kept object stays in its pool slot. A reload fills only the emptied slots, so no object is ever created twice.
- **Atoms in the record:** behind a build flag, off until the reload bench measures them, because the estimate was +30 to 40 % per body read.
- **Store format** 1 → 2 with chunk 1, the only card-format change of chunks 1 and 2. It moves fields, puts every length of a record before its data, and gives each pool entry its own length. Old entries become misses and compile once more. There is no migration code.
- **Memory truth:** each chunk is judged on the ha-fit peak replayed through ESP-IDF's TLSF, not on census bytes.
- **Speed gate:** the new P4 reload bench (`js-reload`, PR #126) at 5 %, and store reads per push and tap must not rise.
- **Expected saving at the ha-fit peak:** about **2.3 to 2.5 MB** at 125 and 500 entities, 2a and 4a included:

| part | where | saving at the peak (125 / 500 entities) |
|---|---|---|
| 2a. raw strings shared with cooked | worker `template-raw-share` | 0.46 / 0.46 MB |
| 4a. pin count: suspendable bodies evicted | worker `evict-suspendable` | 0.44 to 0.47 / 0.44 to 0.48 MB |
| chunk 1. stub and record (lean headers) | this design | 0.79 / 0.79 MB (0.66 if the stub ends at 60 B) |
| chunk 2. the record owns the pool | this design | ≤ 0.23 / 0.23 MB (after 2a and chunk 1; the recursive identity rule may lower it) |
| chunk 3. atoms in the record (flagged) | this design | 0.55 to 0.58 / 0.55 to 0.58 MB |
| **all** | | **≈ 2.3 to 2.5 MB** |

- **Against the gap,** the measured gap to the 24 MB line is 3.15 MB at 125 entities and 4.38 MB at 500 (flash-code.md). This does not close it alone.
- It is general: htmx gains about 8 % of its JS heap at rest, and it needs no flash.

## What an evicted function keeps today

A lazy function is a header (`JSFunctionBytecode`, a GC object) plus a body. The body is read from the store on the first call and dropped by the host's eviction passes (lazy-functions.md). Eviction frees the bytecode, the line table, `vardefs` and the bytecode's atom references. It keeps:

- the 104-byte header and its closure variables (one arena block);
- the constant pool, built at the first read and never freed (ADR 0018: identity of template objects and nested functions);
- every atom of the script, through the blob's atom table (`JSLazyBlob.atoms`);
- the whole body of every async function and generator once called, because they are skipped.

Measured at the peak at 125 entities:
- 18 693 headers, of which 17 310 have no body in RAM and 14 663 were never called;
- 3 455 pools, 2 647 of them belonging to evicted functions;
- 24 934 atoms in blob tables;
- 488 async or generator bodies.

## 1. The stub and the record, field by field

**The constraint:** nothing read at closure creation moves into the record, or every function expression reads the card. The readers:
- `OP_fclosure` takes the nested header from the **running parent's** pool. The parent's record is resident, because it is running and pinned.
- `js_closure` and `js_closure2` read the child's `func_kind`, `has_prototype`, `func_name`, `defined_arg_count`, `closure_var_count` and its closure variables' types and indices.
- `js_op_define_class` reads `func_kind` and `defined_arg_count`.

Offsets are the census build's (`offsetof`, wasm32, the ELF ABI riscv32 shares).

| field | today: offset, bytes | read without the body by | goes to |
|---|---|---|---|
| GC header (refcount, type, mark, list link) | 0, 16 | GC, refcounts | **stub** |
| flag bits (12, `is_sized`, `called`) and the pin count (4a, 16 bits in the padding) | 16, 4 | closure creation (`func_kind`, `has_prototype`), classes (`need_home_object`, `is_derived_class_constructor`), eviction | **stub** |
| `byte_code_buf` | 20, 4 | whether a body is there | **stub**, as the record pointer (NULL when evicted) |
| `func_name` | 28, 4 | closure creation (`name`) | **stub** |
| `closure_var` | 36, 4 | closure creation | **stub**, derived: the variables sit right after the stub (`b + 1`), as the lazy reader lays them out already |
| `defined_arg_count`, `closure_var_count` | 44 and 50, 4 | closure creation (`length`, captures) | **stub** |
| `realm` | 56, 4 | the load (the record is read in it) | **stub** |
| `cpool`, `cpool_count` | 60 and 52, 8 | GC marking of kept entries; the anchor that finds them again | **stub**; the entries belong to the record (section 2) |
| `lazy_blob`, `lazy_off`, `lazy_len` | 92, 12 | the load | **stub** |
| `byte_code_len`, `vardefs`, `arg_count`, `var_count`, `stack_size`, `var_ref_count` | 24 to 50, 20 | nothing: calls load first | record |
| `filename`, `line_num`, `col_num` | 64, 12 | only `Function.prototype.fileName`, `lineNumber`, `columnNumber` (fork getters) | record; the getters load it |
| `source_len`, `pc2line_len`, `pc2line_buf`, `source` | 76, 16 | nothing (`toString` and backtraces load the body or run it) | record |
| pool entries (nested headers, template objects, strings, numbers) | the pool array | nothing outside the parent's code | record, with the give-back rule |
| the atoms the record uses | the blob's table | nothing outside the code | record, with the flag (section 3) |

- **Stub:** 16 + 4 + 4 + 4 + 4 + 4 + 4 + 4 + 12 = **56 B** (a 56-byte arena class), plus 8 B per inline closure variable. Today it is 104 B.
- **Fallback:** if deriving the closure-variable pointer turns out invasive, the stub keeps it and is 60 B (a 64-byte block). The saving is then 40 B a stub instead of 48.
- The pin count takes the padding that the earlier design gave a 16-bit `cpool_count`. So `cpool_count` stays 32-bit in the stub, with no cap on pool size.
- **Record of a lazy function:** one block allocated at load:
  - the record struct (48 B: the moved fields);
  - `vardefs`, the code and the line table, laid out after it.

  One allocation and one free per load and eviction, instead of three. Records past 512 B go to TLSF, which coalesces their frees, where an arena class keeps a freed slot.
- **The pool array** is a separate block, because it can outlive the record (section 2).
- **A function without a locator** (the top level, direct eval) is one block with the same layout (stub, closure variables, record, pool, code) and is never evicted.
- **The call path:** `JS_CallInternal` loads when the record pointer is NULL (as today with `byte_code_buf`), then reads the frame's sizes and the code through the record: one more pointer load per call. The bench's resident pass covers it.
- **Kept in the stub, could move later:** each closure variable's `var_name` (4 of its 8 B). It is used only by running code (error messages, debug), but its entry is read at closure creation, so moving it splits the entry. About 0.09 MB plus the atoms only those names hold. Not measured, and not in the chunks.
- **Mechanics:** about 200 `b->field` sites under `QJS_LAZY_FUNCTIONS`. The reader and writer move the 20 B of counts and the 12 B of position from the header record (in the parent's body) to the function's own body record: about 10 B (LEB128) more per body read, the same less per header (estimated from the field list).
- **The body record's layout changes once, in chunk 1 (format 2):**
  - **Every length comes before the data.** Today `JS_ReadFunctionBody` reads the local, pool and code counts first, but the line table's and the source's lengths only after the code. The one-block record must be sized before it is read.
  - **Each pool entry gets its own length** (LEB128, 1 to 2 B an entry). Today the pool is one `cpool_size` span, skipped only as a whole on a reload. Template objects and nested header records have no length of their own. Chunk 2 must skip the kept entries one by one, so it needs these lengths. Putting them in chunk 1 means the card format changes once.

## 2. Identity: what giving back may drop

At eviction the record is freed. For each pool entry:

- **Primitives always** (strings, numbers, BigInts): the pool drops its reference. Strings have no identity, so a later read makes an equal string and no program can tell. Only strings with a count of 1 free memory; the others were shared anyway.
- **An object only if nothing else holds it, strongly or weakly:**
  - **template object:** the cooked array and its `raw` array both have a reference count of 1, and neither has a weak reference (`first_weak_ref == NULL`: no `WeakMap` or `WeakSet` key, `WeakRef` or `FinalizationRegistry` target). Any other strong reference (Lit's template cache, a variable, a closure's captured variable, a value on a stack) raises the count.
  - **nested header:**
    - a count of 1, so no closure object made from it lives (each holds a reference);
    - a pin count of 0;
    - and nothing in its own pool that must be kept, recursively. A header released while its pool holds a pinned template would be read again as a second header, whose pool would make a second template object for the same site. The census did not apply this last condition (below).
- **A kept object stays where it is:**
  - The pool array is freed only when every slot was given back. Otherwise it stays, with the given-back slots emptied (`JS_UNINITIALIZED`, which no constant can be).
  - A reload reads the pool part of the record into the empty slots only, and skips the kept entries' bytes by their lengths (format 2, chunk 1). A kept object is therefore found again in its slot, never created twice.
  - The GC marks a kept pool through the stub's `cpool` as it does today.
- **Cost of the test:** two words per pool slot (count and weak list) and the pin count; for nested headers, their pools' slots too. Census measured it for the whole heap in one pass; at eviction it runs per evicted record, after the walk that picks the records. Freeing a GC object unlinks it from `gc_obj_list`, so the pass collects first and frees after the walk.
- **Pins (4a)** decide which records are given back at all: every live frame of a function pins its record, running (`JS_CallInternal`) or suspended (generators, async functions, async generators, from `async_func_init` to `async_func_free`), and the writer pins while writing. `JS_EvictFunctionBodies` gives back exactly the unpinned records, of every kind. The worker's API: `uint16_t pins` in the stub, `js_function_pin` and `js_function_unpin`, saturating at 65 535 (a body kept, never one freed early).
- **Measured** (125 entities, the census): of the 485 template objects in evicted functions' pools at the peak, 316 are held by another strong reference and 88 only by a weak one; **81 (0.08 MB)** can go. Most nested headers stay too: 14 663 of the 17 310 bodiless headers belong to pools that stay, mostly because their closures live (class methods, module-level functions).
- **The census's nested-header rule was not recursive** (`cts_freed` in `quickjs.c` on `code-to-store-census`: count 1 and parent evicted or released). So 4b's 0.26 MB is an upper bound until the census is rerun with the recursive rule (chunk 2, first step).

- **No third channel:** a page cannot mark a template it does not hold. Template arrays are frozen, and QuickJS-ng refuses private fields and brands on non-extensible objects (`JS_DefinePrivateField`, `JS_AddBrand`), so the constructor-return trick throws. The tests check it, in case a QuickJS update changes it.

**Tests** (`lazy.rs`, plain, and with `QJS_LAZY_STRESS` in the fork's own suites):
1. the existing `evicted_bodies_reload_and_keep_template_identity`;
2. a `WeakMap`-keyed variant: a template whose only other reference is a `WeakMap` key survives an eviction and is the same object after the reload (`wm.has(t())`);
3. a closure made before an eviction next to one made after: `a = outer(); evict; b = outer()`. Both inner functions return the same template object, and `a` still runs. Its header was kept because `a` holds it.
4. the recursive case: an inner function whose closures are all gone but whose template the page holds. Evict the outer function, call it again, and the inner function's template is the held object.
5. unheld templates are given back and read again (the census's 81), and a primitive-only pool is freed whole;
6. stamping a private field on a template array through a constructor's return value throws.

## 3. Atoms in the record (flagged)

- **Today:** `JS_ReadObjectAtoms` interns the whole atom table of a script when the script is read. The blob keeps a reference to each atom while any function of the script lives.
- **With `QJS_LAZY_RECORD_ATOMS`** (cargo feature `js-lazy-record-atoms`, off by default):
  - Each record carries the strings of the atoms it uses: its variables, atom operands and its pool's nested stubs' names.
  - A read interns them into a temporary index table, rewrites the operands as today (`put_u32`) and drops the table.
  - The blob keeps no atom table, and the script's head interns only its own atoms.
  - Atoms then live exactly as long as a stub or a loaded record uses them.
  - Symbols and private names stay in the head (none sit in the blob tables, measured).
- **A build flag, not a runtime option:** it changes the reader and the writer, and as a C define it enters `BUILD_ID`, so the store key needs no new field. `Key::new` hashes `keep_source` and `keep_debug`; `min_size` is reader-only.
- **Measured bound:** atoms only blob tables hold (7 233, 0.33 MB with headers) plus the tables (0.21 MB): **0.55 MB** at the peak at 125 and 500 entities, 0.61 at rest. With chunk 2, 0.03 MB more.
  - Freed atoms leave their 4-byte `atom_array` slots behind (the array does not shrink; QuickJS reuses free slots), so expect less on the replay.
- **Cost:** 18.4 distinct atoms per body read on average, 182 characters, 220 B as written strings, against 643 B per read today: **+34 % bytes, no extra reads**.
  - Per interaction at 125 entities: the push +28 KB (on 98 KB), the tap +67 KB (on 161 KB).
  - Interning adds about 18 hash lookups and 180 characters hashed per read. The P4 estimate (45 instructions per byte read) is up to +30 to 40 % per body read.
  - **Measure it first:** build the reader alone and run the reload bench with and without the flag. It stays off unless `js-reload` stays within 5 %.
- **Why not keep a table:** a released atom's id is reused by another string, so a table of atom ids without references goes stale. A table of offsets into the head's atom section keeps 4 B per entry and costs an extra store read per missing atom.

## 4. Store format and migration

- `code_cache.rs` `FORMAT` goes **1 → 2 with chunk 1**. Chunk 1 moves the counts and the position from header records to body records, puts lengths first and gives pool entries their own lengths (section 1). Chunk 2 then changes only how a record is read, not the card. Chunk 3 changes the card behind its flag.
- `BUILD_ID` (the QuickJS sources, defines and target) already changes with any fork change. The bump records the layout change in this crate. Today `FORMAT`'s comment says it covers only the entry layout (header and MACs), with the bytecode left to `BUILD_ID`, so chunk 1 widens that comment to the record layout.
- **Old entries become misses.** Their keys are never computed again, so the script compiles once and is written under its new key. No migration and no version check on the read path.
- **Old entries leave late.** ADR 0024's store evicts the lowest class first: a Code put on a full tier removes HTTP-cache entries (class Cache) before any stale Code entry, and stale Code entries only then go, least recently used first.
  - On the SD card that costs space, not correctness.
  - On the 3.4 MB flash tier, stale code can outlive the whole HTTP cache after an update.
  - **Open for the owner:** accept that, or sweep other builds' `jsbc.` entries at start. A sweep needs a listing `BlobStore` does not have, or keys that name the build so that a prefix can be dropped.

## 5. Memory truth: how each saving is checked

Census bytes are not peak bytes. A freed small block becomes a free slot in its 4 KB arena page, and the page's 16 KB chunk returns to TLSF only when all its pages are free (compact-arenas.md). So each chunk is judged on the device's heap:

- **Method:**
  - Record `HA_FIT_ALLOC_TRACE` from `ha-fit-run`, composed row (`store,intl,idb,strips`), at the floor (`--page-heap-mb 30.5` at 125 entities, `31.5` at 500), before and after the chunk.
  - Replay both traces through ESP-IDF's TLSF (`tools/measure/tlsf_replay.c`) as `replay <trace>`, with no page model. The trace already holds the 16 KB chunks the built allocator takes, so this is the invocation behind compact-arenas.md's 27.37 / 28.33 MB row. `K` modelled pages for traces of the earlier allocator.
  - Before and after run at the same budget.
  - Compare **in use at the peak** and **address space (high-water)**.
- **Pass:** the peak drops by at least 80 % of the chunk's saving below, at both sizes, and the high-water mark does not rise.
- **Where each saving comes from, and why the replay may differ:**

| part | blocks it changes (32-bit classes) | when | expected on the replay |
|---|---|---|---|
| 2a | raw strings not allocated (string classes, 24 to 512 B) | at creation | about all of it |
| chunk 1 | stub 104 + 8n → 56 + 8n (one class down, 48 B on average); the record (48 B) only while loaded, with its parts in one block | at creation | about all of it: smaller blocks, no frees |
| 4a | async bodies freed (code, `vardefs`, pool) | at eviction | slots in mixed classes; reused by later loads |
| chunk 2 | template arrays, their strings and shapes, nested stubs and pools freed | at eviction | arena slots of small classes: the risk |
| chunk 3 | atom strings (small classes) and the blobs' tables (large, TLSF) freed; `atom_array` slots stay | at load and eviction | the tables in full; the atoms partly |

- **Where eviction sits relative to the peak:**
  - The host evicts idle bodies at its periodic GC, before a GC the core asks for when the JS heap is over half its limit, and every idle body on out of memory.
  - At the floor the peak comes under that pressure, so the frees come before the peak.
  - They lower it only where the peak's own allocations reuse those classes: record loads reuse record classes, but templates and atoms may not. That is why the replay decides.
- **If a chunk misses 80 %:**
  - Count free arena slots by class at the peak (the census's scratch walk over the page map) to see which class keeps the saving.
  - Then decide whether those frees should come from the record's single block instead.
  - Chunk 1's record already does: one block, often past 512 B, so TLSF.

## Chunks, in build order

Every chunk is done only when all of these pass:
- **ASan:** QuickJS-ng's `tests.conf` and the test262 fast subset under ASan, with arenas bypassed and with free blocks poisoned (as compact-arenas did), plain, forced (`QJS_LAZY_FORCE`) and stressed (`QJS_LAZY_STRESS`), with no report.
- **test262 forced and stressed:** the same 52 known errors as stock. The `QJS_LAZY_STATS` counts show loads and evictions, and for chunk 2 given-back pool entries.
- **Identity tests:** section 2's list, plain and stressed, and our crate's tests with the feature on and off.
- **ha-fit peak by TLSF replay:** at least 80 % of the chunk's saving at 125 and 500 entities (section 5).
- **Store reads per push and tap do not rise:** 380 / 598 bodies at 125 entities, 488 / 802 at 500 (the census's figures). The counter is the cumulative `bodies read` of `QuickJsHost::pressure` (the engine's `lazy_stats().loads`, on main). Chunk 1 adds a few lines to `ha_fit.rs` to print it before and after the push and the tap; the census's `ha-fit-cts` lines are on a branch not for merge. Atoms aside: chunk 3 adds bytes, not reads.
- **Reload bench:** the P4 `js-reload` (PR #126) `reload_us` and `warm_us` within **5 %** of the baseline in `cross-p4`.
- **Call path:** the bench's resident pass is too coarse to resolve one more load per call (600 calls). For chunk 1, compare the JS corpus's `events` times in the `cross-p4` log (printed, not gated) before and after, as compact-arenas did (+1.3 to +1.7 % there).

| # | chunk | depends on | saving at the peak (125 / 500) | speed risk | effort |
|---|---|---|---|---|---|
| 0 | reload bench (`js-reload`), PR #126 | | none (the gate) | | done |
| — | 2a, raw strings shared (worker) | | 0.46 / 0.46 MB | one compare per template element | days |
| — | 4a, pin count (worker) | | 0.44 to 0.47 / 0.44 to 0.48 MB | none expected | days |
| 1 | **stub and record**: the split, the record as one block, format 2 | 4a merged (the pin count sits in the stub) | **0.79 / 0.79 MB** (0.66 at 60 B) | one load per call | 1 to 2 weeks |
| 2 | **the record owns the pool**: give-back rule, emptied slots, reload fills them | 1 | **≤ 0.23 / 0.23 MB** | reloads rebuild given-back entries | 1 week |
| 3 | **atoms in the record**, behind `js-lazy-record-atoms` | 1 (2 for the last 0.03 MB) | **0.55 to 0.58 / 0.55 to 0.58 MB** | interning per read: measure first | 2 to 3 weeks |

- **Chunk 1, stub and record.** Section 1's split, closure variables inline after the stub, record struct plus `vardefs`, code and line table in one block, the fork getters loading the record, `FORMAT` 2.
  - **Its saving:** 48 B on 17 310 stubs at the peak (17 215 at 500) = **0.79 MB**, 0.82 / 0.83 MB at rest. Loaded functions cost what they do today (56 + 48 B). htmx: 2.9 KB at the end, 14.1 KB at rest.
  - **Its gate:** `reload_us`, and the corpus `events` times for the call path.
- **Chunk 2, the record owns the pool.**
  - **First step:** rerun the census with the recursive nested-header rule, to replace the upper bound.
  - Then section 2: at eviction, give back primitives and unheld objects, empty their slots, and free the pool array when it is empty. At reload, read the pool part of the record into the empty slots.
  - **Its saving:** 2b + 4b measured 0.36 MB. After 2a (raw copies already gone) that is 0.31, and after chunk 1 (1 785 released stubs are 48 B smaller) **≈ 0.23 MB**, at 125 and 500 entities.
  - **Its gate:** `reload_us`. Today a reload skips the pool's bytes (41 KB over 221 reloads at 125 entities); now it builds the given-back entries.
- **Chunk 3, atoms in the record.**
  - **First step:** the reader prototype with and without the flag on the reload bench. If `reload_us` rises by more than 5 %, the flag stays off and the chunk stops there.
  - Then section 3.
  - **Its saving:** **0.55 MB** (0.58 with chunk 2's released stubs), at 125 and 500 entities.
- **Sum:** 0.46 + 0.44 to 0.47 + 0.66 to 0.79 + ≤ 0.23 + 0.55 to 0.58 ≈ **2.3 to 2.5 MB** at the peak, about what the five items gave with their overlaps removed.
- **Order:**
  - Chunk 2 comes before 3: it needs no format change and has no flagged speed risk.
  - Chunk 3 is last, because it can fail its gate and then stops behind its flag.
  - 2a and 4a land first and independently.

## Chunk 1, built and measured

The stub and the record as section 1 lays them out, behind `QJS_LAZY_FUNCTIONS` (fork branch `function-record`, ADR 0009 amendment). With the define off the C is stock.
- **Stub:** 56 B on 32-bit (a static assertion), the closure variables inline after it (`js_closure_vars(b)` is `b + 1`). **Record:** 48 B; for a sized record one block with its variables, code, line table and kept source after it, given back whole at eviction. Code paths read the moved fields through `JS_BREC(b)`, which is `b` itself with the define off.
- **Format 2** (`code_cache.rs` `FORMAT` 2, the blob's version byte `BC_VERSION_LAZY` changed too): the header keeps the flags, name, `defined_arg_count` and the closure variables; the body begins with every count and length (arguments, variables, stack, var refs, pool, code, and with debug the file, line, column, line-table and source lengths); each pool entry has its own LEB128 length. A reload after an eviction already skips the kept pool entry by entry with those lengths.
- **`min_size` as before:** a header byte holds what those lengths add over format 1's body, and the reader holds `body length − prefix` to the store's `min_size`. So the same functions are read with their parent as before chunk 1; without it about 430 more bodies crossed the 64 bytes and became headers of their own (below).
- **Not one block:** a top level read from a sized record (a lazy script's or module's) is stub, record and pool as three blocks like any lazy function, since its sizes are only known once its body is read (ADR 0025 note).
- **The getters** `fileName`, `lineNumber` and `columnNumber` read the record, loading it if it was evicted.

**ha-fit** (composed `store,intl,idb,strips`, `--features ha-fit-native-intl,ha-fit-shadow-dom`, wasm32 in Node 26 in a Linux container, each build with its own primed store, the same cap before and after: 30.5 MB at 125 entities, 32 at 500). Before is `main` at `eb16b58` (2a and 4a in). MB:

| | TLSF peak | TLSF at rest | TLSF high-water | free below it | requested peak / at rest | QuickJS malloc at rest |
|---|---|---|---|---|---|---|
| 125, before | 26.18 | 25.83 | 27.09 | 0.95 | 25.71 / 25.49 | 15.66 |
| 125, chunk 1 | **25.36** (−0.82) | **24.99** (−0.84) | 26.71 | 1.43 | 24.89 / 24.64 | 14.81 |
| 500, before | 27.23 | 26.71 | 27.94 | 0.68 | 26.74 / 26.35 | 16.51 |
| 500, chunk 1 | **26.51** (−0.72) | **25.96** (−0.75) | 27.63 | 1.12 | 26.03 / 25.60 | 15.66 |

- **Memory gate met:** the TLSF peak falls by 0.82 and 0.72 MB, 104 % and 91 % of the census's 0.79 MB; QuickJS's own malloc by 0.85 MB at both sizes. The freed stubs leave holes: free blocks below the high-water mark grow by about 0.45 MB, which is why the peak falls less than malloc.
- **Without the prefix** (`min_size` measured on the format-2 body) the peak fell 0.06 / 0.04 MB more (25.30 and 26.47), with 59 / 61 more load reads and 1 to 3 more per push and tap; the prefix keeps the reads.
- **Store reads per push and tap** (`ha-fit-pressure-at`, the cumulative `bodies read`, same build and tapes): 125 entities 382 / 623 before, 383 / 623 after; 500 entities 501 / 840 before, 501 / 839 after. Load reads 3 936 → 3 901 and 3 948 → 3 914. The census's 380 / 598 and 488 / 802 were taken on its own build.
- **Speed** (`cross-p4`, before = main): `js-reload` `reload_us` 18 187 → 18 766 (**+3.2 %**, gate 5 %), `warm_us` +0.1 %. Call path, the corpus `events` times: dashboard 61.9 → 62.1 ms, htmx 588.0 → 589.9 ms (+0.3 %). Checking the bytecode's length per opcode in the reader cost 2 % more (19 316); it is checked at the atom fixups only, the one place that writes past an opcode's first byte. 18 187 µs, the baseline before any chunk, is the reference for the cumulative figure of each chunk.
- **Checks:** probes, nodes (5 996 / 6 170), the push and the dialog as before; refused 0, problems 0. Fork suites: `tests.conf` 0 errors in every build below; the test262 fast subset 52 known errors in 81 192 runs, the same tests as stock, in stock, lazy, forced under ASan, stressed under ASan and stressed `-m32` builds; a stressed ASan build with poisoned arena blocks (`QJS_ARENA_ASAN`) runs `tests.conf` and the two lazy tests. `lazy-record-test` and `lazy-pin-test` pass in each lazy build.

## Chunk 3, built and measured

Section 3 behind `QJS_LAZY_RECORD_ATOMS` (cargo `js-lazy-record-atoms`; measure `ha-fit-record-atoms`; P4 board `js-lazy-record-atoms`), on chunk 1 without chunk 2. **Off by default in the crate. On for the P4 boards since 2026-12-07, by owner decision: the owner took the 0.55 MB at the peak over the slower body reads (about +25 to 65 ms per tap on the HA yardstick). Bodies are evicted only while the JS heap holds over half its limit, so pages under that pay nothing. The `js-reload` baseline was re-written with the flag on.**
- **Format:** each body of a lazy blob starts with its own atom table (LEB128 count, then entries as in the blob's head table); its atom indexes are into it. The writer swaps a per-body table in around each body and moves it in front of the body once written; the table counts in the `min_size` prefix, so it adds bytes, not reads. The prefix is one byte and saturates at 255: a body under `min_size` (64 B) whose prefix (lengths and table) passes 255 B is measured larger than it is and stays a stub instead of being read with its parent. Kept one byte: only names over about 250 B in total make it, and the reads stay right, only one more of them. A read interns the table, reads the body against it and drops it. The head keeps only the atoms outside bodies, and the blob none. `BC_VERSION_LAZY` (and `BUILD_ID`) differ with the define.
- **ha-fit** (as chunk 1's table, the flag off → on on the same head, MB):

| | TLSF peak | TLSF at rest | high-water | free below it | QuickJS malloc | atoms |
|---|---|---|---|---|---|---|
| 125 entities | 25.36 → **24.78** (−0.58) | 24.99 → 24.43 | 26.73 → 26.13 | 1.45 → 1.28 | 14.81 → 14.07 | 32 942 → 23 586 |
| 500 entities | 26.51 → **25.96** (−0.55) | 25.97 → 25.41 | 27.66 → 27.13 | 1.39 → 1.42 | 15.66 → 14.92 | 33 503 → 24 147 |

  The memory gate is met: 105 % and 100 % of the census's 0.55 MB, well over the 0.15 MB go/no-go on the peak. Store reads per push and tap are unchanged (383 / 623 and 501 / 839), load reads +2.
- **Speed:** the reload bench reads 432 530 → 583 273 bytes (+35 %, the census said +34 %). On the P4 (`cross-p4`, the flag turned on in the board for one run of PR #134, then reverted) `js-reload` `reload_us` is **37 511**, +106 % on 18 187 (+100 % on chunk 1's 18 766); `warm_us` +0.4 %, the corpus `events` +0.2 % (dashboard 62.2 ms, htmx 591.2 ms). The estimate was +30 to 40 %: each body read interns about 18 atoms, and each intern allocates a string, hashes it and frees it again when the atom exists. With the flag off the C differs from chunk 1's only in how an atom table entry is interned (below), which the bench's body reads do not use: `cross-p4` measures 18 770 again.
- **Per interaction:** a body read costs 24 926 instructions with the flag off and 49 815 with it on (the bench's `body_ns`, guest ns = instructions; its bodies are about as large as Home Assistant's). Times the reads per push and tap, at 400 MHz and IPC 1.0 to 0.5: at 125 entities the push (383 reads) +24 to 48 ms and the tap (623) +39 to 78 ms (78 to 155 ms in all); at 500 entities the push (501) +31 to 62 ms and the tap (839) +52 to 104 ms (104 to 209 ms in all). Against 0.55 to 0.58 MB at the peak.
- **A cheaper reader** (fork `ae9eabc3`): an 8-bit atom table entry is hashed and looked up on the read buffer, and only a new atom makes a string; tables of up to 64 atoms live on the stack. About half of the bench's entries are real misses (names only that body uses), and they still allocate. On the P4 (`cross-p4` of `790dba7`, the flag on for that one run, then reverted) `reload_us` is **30 528**, +68 % on 18 187 (was +106 %), `body_ns` **40 541**, +63 % on 24 926 (was 49 815); `warm_us` +0.4 %. Per interaction, at 400 MHz and IPC 1.0 to 0.5: at 125 entities the push +15 to 30 ms, the tap +24 to 49 ms (63 to 126 ms in all); at 500 entities the push +20 to 39 ms, the tap +33 to 66 ms (85 to 170 ms in all). Host callgrind per body read: off 11.3 k instructions, on 31.3 k → 21.7 k. With the flag off the lookup on the bytes is on too, for the head's table.
- **So the flag stays off,** as section "Chunks" decides for a rise over 5 %. The 0.55 MB would need interning at a fraction of today's cost per atom (a lookup without allocating, or the head's atom section by offset, section 3), measured again on the reload bench.
- **Checks** (fork `472b9151`): with and without the define, the fork's `tests.conf` 0 errors and the test262 fast subset 52 known errors in 81 192 runs, the same tests as stock, forced and stressed under ASan and stressed `-m32`, and in the plain lazy build; a stressed ASan build with poisoned arena blocks runs `tests.conf` and the lazy tests. `lazy-record-test` and `lazy-pin-test` pass in every forced build, with and without the define; the record test checks the atom lifetime, a wide name with 8-bit contents, atom tables of 40 to 80 names (64 fit on the stack) and that a body read out of memory throws (it failed before the fix with no exception set). Without the define the stock build passes the same suites (52). The crate's library tests pass with `js-lazy-functions,js-lazy-record-atoms` (172). The body writer refuses a non-constant symbol atom (a read would make a new symbol); no JS source was found that puts one in a body, so that path has no test.

## Measured bounds (the census)

`JS_ComputeCodeToStore` (fork branch `lhns/quickjs-ng` `code-to-store-census`, under `QJS_CODE_CENSUS`, not compiled in by default) answers, per item, what it would free on the live runtime at each census sample of ha-fit (the peak, after the load, after the push, at the end and at rest) and in htmx's run.
- Its scratch memory comes from the C library's `malloc`, outside QuickJS's and the measuring allocator's accounting.
- So the runs reproduce the census rows: 26.87 / 26.54 MB at 125 entities (26.86 / 26.53 in ha-fit.md) and 28.08 / 27.68 at 500.
- MB is MiB; bytes are the build's own (wasm32, the riscv32 layout).

| item | saving at the peak, 125 / 500 | at rest, 125 / 500 | htmx (end / rest) |
|---|---|---|---|
| 2a. raw strings shared with cooked | 0.46 / 0.46 MB | 0.46 / 0.46 MB | 0 / 0 |
| 4a. async and generator bodies evicted when no frame is suspended | 0.44 to 0.47 / 0.44 to 0.48 MB | same | 0 / 0 |
| 1. lean headers (40 to 48 of 104 B per header without a body) | 0.66 to 0.79 / 0.66 to 0.79 MB | 0.69 to 0.82 / 0.69 to 0.83 MB | 2.9 / 14.1 KB |
| 3. atoms only evicted code uses, and the blobs' atom tables | 0.55 / 0.55 MB | 0.61 / 0.61 MB | 6.5 / 17.6 KB |
| 2b + 4b. pool entries released with the body | 0.36 / 0.36 MB (0.31 after 2a) | 0.41 / 0.41 MB (0.34 after 2a) | 0 / 12.1 KB |

- **2a:** 1 511 of 1 513 raw strings at 125 entities (1 599 of 1 601 at 500) equal their cooked string character for character and are separate copies held only by the raw array. That is 0.46 MB of the 0.76 MB of pool strings, at the peak and at rest. It applies to pinned templates too.
- **4a:** `JS_EvictFunctionBodies` skips every `func_kind` but normal.
  - 488 bodies stay, 0.47 MB at the peak and at rest (501 and 0.48 MB at 500).
  - 0.44 MB of it belongs to functions whose only reference is their parent's pool: no closure, so no frame.
  - An evicted async body is read again at its next call, like any other body.
- **2b:**

| templates in evicted functions' pools (125 entities) | peak | at rest |
|---|---|---|
| all, with their strings and arrays | 485, 0.74 MB | 601, 0.83 MB |
| releasable (count 1, no weak reference) | **81, 0.08 MB** | 137, 0.12 MB |
| pinned by another strong reference | 316 | 318 |
| pinned only by a weak reference | 88 | 146 |

  Templates plus strings with a count of 1 come to 0.10 MB at the peak, about half of it raw copies.
- **4b:** headers whose only reference is their parent's pool, with the parent evicted or itself released.
  - Counts: 1 785 at the peak, 1 920 at rest.
  - Headers and closure variables: 0.21 / 0.22 MB.
  - Their pools: 0.05 MB.
  - Pool arrays of kept functions whose every slot goes: 0.01 MB.
  - **0.26 MB** at the peak, an upper bound (section 2).
- **3:**

| atoms (125 entities) | peak | at rest |
|---|---|---|
| in some blob table | 24 934, 1.16 MB | 24 934, 1.16 MB |
| only blob tables hold them | **7 233, 0.33 MB** | 8 593, 0.39 MB |
| only blob tables and released headers (with 4b) | 573, 0.03 MB | 576, 0.03 MB |
| the blob tables themselves (4 B per entry) | 0.21 MB | 0.21 MB |
| symbols and private names in blob tables | 0 | 0 |

- **Reads:**
  - At 125 entities the push reads 380 bodies (98 KB) and the tap 598 (161 KB).
  - At 500 entities: 488 (114 KB) and 802 (192 KB).
  - These are record bytes, what QuickJS asks the store for. On the card the store reads whole 1 KiB chunks into a 16-chunk window, each checked by its MAC (`code_cache.rs`). A record 220 B longer crosses a chunk boundary about 0.2 times more often: card bytes about +13 %, card reads unchanged.
- **htmx** is the corpus page in `heap-cap-script --htmx` (its polling and three taps), without a store. "End" is after its taps, "at rest" after the host evicts every idle body.

### Considered, not worth it

- **Top-level bodies** (no locator): 246 bodies, 18 KB.
- **The store's MAC tables and read window** (0.11 MB, flash-code.md): they are what makes reading from the card safe.
- **Moving the closure variables whole** (0.18 MB): a store read per closure creation. Only their names could move (section 1).

## The reload bench (chunk 0, PR #126)

- **Before it,** the P4 speed suite never read an evicted body back from a store:
  - the board's script host runs with `Config::default()` (no store, no secret);
  - the JS suite's corpus evicts only after its last call;
  - and no `js:` timing is gated.
- **The new case** (`crates/embedded-browser-js/src/bench/reload.rs`, run by the JS suite in lazy builds, so on the P4 image):
  - 600 functions compiled through an in-RAM `BlobStore` that pins, with a secret: the blob sits in the store, and every read is MAC-checked as from a card.
  - Records average about 570 B, with about 18 atoms each that no other function uses.
  - A tagged template in every third function (half held by the page), a nested function in every fourth. No async functions or generators, to stay comparable with the baseline (they go once no frame is left, item 4a).
- **How it measures:**
  - Call all once.
  - Time a resident pass (`warm_us`).
  - Evict all, then time the same pass (753 bodies read again, about 430 KB). `reload_us` is the difference.
  - It also prints the time per body and per KiB.
- **The gate:** `scripts/qemu-p4-speed-gate.py` gates page `js-reload` at 5 % instead of 15 %. Per KiB is reported but not gated: moving bytes into the record lowers the time per KiB while a reload may get slower.
- **First P4 figures** (QEMU, `cross-p4` of PR #126): 753 bodies, 429 623 B of records, `reload_us` 18 189 (18.2 M instructions). That is **24.2 k instructions per body and 43.4 k per KiB**, or 45 to 91 us per body at 400 MHz and IPC 1.0 to 0.5. That is close to the estimate of 45 instructions per byte read (about 26 k for 570 B), with the MAC checks and allocations included. The 5 % gate is 0.91 M instructions, above the 0.5 M floor.

## Rerun

- **The census:** on the fork branches `lhns/quickjs-ng` `code-to-store-census` (`68641ff`) and `lhns/rquickjs` `code-to-store-census` (`26566a6`, its submodule at it), and this repo's branch `code-to-store-census` (`bd3efda`: the `ha-fit-cts` and `htmx-cts` lines, the root workspace pinned at that rquickjs rev; measurement only, not for merge).
  - The tapes are not committed (ha-fit.md).
  - Build as in ha-fit.md's Rerun, with `--features ha-fit-native-intl,ha-fit-code-census`.
  - Run one `ha-fit-run` that primes the store uncapped, then one at the floor (`--page-heap-mb 30.5` for 125 entities, `31.5` for 500), `--methods store,intl,idb,strips`.
  - htmx: `heap-cap-script <any page> --htmx`.
  - Each prints `ha-fit-cts at=peak|load|push|end|rest` with `name=value` pairs.
- **The replay:** add `HA_FIT_ALLOC_TRACE=<file>` to the floor run, build `tools/measure/tlsf_replay.c` as its header says, and run `replay <file>` (no `K`; compact-arenas.md's Rerun).
- **The reload bench:** `cargo test -p embedded-browser-js --features bench,js-lazy-functions --lib bench::reload -- --nocapture` on the host. On the P4, the `cross-p4` job's QEMU run.
