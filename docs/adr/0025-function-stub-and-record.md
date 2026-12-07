# 0025. A lazy function is a stub plus a record

Status: Accepted (chunk 1 built, 2026-12-04)
Date: 2026-12-04
Extends: [ADR 0018](0018-lazy-function-bodies.md). Design and measured bounds: [docs/js/code-to-store.md](../js/code-to-store.md).

## Context
- **What ADR 0018 keeps after an eviction:**
  - the whole 104-byte header (`JSFunctionBytecode`, a GC object);
  - the constant pool, built at the first read and never freed, so that template objects and nested functions keep their identity;
  - every atom of the script, held through the blob's atom table;
  - every async and generator body, because those were never evicted.
- **The code census** (#116, #125) measured what that costs on Home Assistant at the ha-fit peak. That is about 2.3 to 2.5 MB over five separate items: lean headers, pool strings and templates, nested headers, atoms only evicted code uses, and suspendable bodies.
- **Owner decision (2026-12-04):** one generic mechanism, not a solution per item. A function keeps a minimal resident **stub**. Everything else is its **record**, which is rebuilt from the store on load and given back on eviction.
  - Lean headers, pool entries with nested headers, and atoms only the code uses all become "what the record owns".
  - Two items stay separate and run in parallel: sharing a template's raw and cooked strings at creation (2a, RAM only), and a pin count (4a, ADR 0018 amendment to come).

## Decision
- **The stub keeps only three kinds of field.** First, what creating a closure reads (`js_closure`, `js_closure2`, `js_op_define_class`), so a function expression never reads the store. Second, what finds the record and the kept objects again. Third, eviction's bookkeeping.
  - The fields: the GC header, the flag bits with `called`, `is_sized` and the 16-bit pin count, a pointer to the record (NULL when evicted), `func_name`, `defined_arg_count`, `closure_var_count`, `realm`, `cpool` and `cpool_count`, and the locator (`lazy_blob`, `lazy_off`, `lazy_len`).
  - The closure variables are stored inline after the stub, and their pointer is derived (`b + 1`).
  - On 32-bit the stub is **56 B** instead of 104, plus 8 B per closure variable.
- **The record holds the rest:**
  - the code and its length, `vardefs` with argument and variable counts, `stack_size`, `var_ref_count`;
  - file, line and column, the line table, and the source;
  - every pool **entry** (the pool array itself is the stub's anchor);
  - with the atom flag below, the strings of the atoms the record uses.
  - For a lazy function the record is one block allocated at load: the record struct, `vardefs`, the code and the line table. The pool array is a separate block, because it can outlive the record.
  - A function without a locator (the top level, direct eval) is one block (stub, closure variables, record, pool, code) and is never evicted.
    - As built (chunk 1): that holds for functions compiled from source or read from stock bytecode. A top level read from a sized record (a lazy script's or module's) has its stub, record and pool as three blocks like any lazy function, because the record's sizes are only known once its body is read. 246 such bodies at the ha-fit peak, 18 KB in all.
- **Give-back rule (identity).** At eviction the record is freed, with every pool entry it may drop.
  - **Primitives always.** Strings, numbers and BigInts have no identity, so dropping the pool's reference is never visible.
  - **An object only if nothing else holds it, strongly or weakly.** That is a reference count of 1 (the pool's own) and no weak reference (`first_weak_ref == NULL`: no `WeakMap` or `WeakSet` key, no `WeakRef` or `FinalizationRegistry` target).
    - For a template object, this holds for both its arrays.
    - For a nested header, it also needs a pin count of 0 and that its own pool has nothing it must keep, recursively. Otherwise a reload would build a second header, and that header a second template object for the same site.
  - **A kept object stays in its pool slot.** The pool array is freed only when every slot was given back. Otherwise it stays with the given-back slots emptied (`JS_UNINITIALIZED`), and a reload fills only the empty slots. So a kept object is found again and never created twice.
  - The test costs O(1) per pool slot (two words read) plus the nested pools' slots. That is what the census did over the whole heap in one pass.
  - A page cannot mark a template it does not hold: template arrays are frozen, and QuickJS-ng refuses private fields and brands on non-extensible objects.
- **Pins decide what is given back.** With the pin count (4a), every live frame pins its function's record, running or suspended. A writer pins it too. Eviction gives back exactly the unpinned records, of every function kind.
- **Atoms in the record sit behind a build flag** (`QJS_LAZY_RECORD_ATOMS`, cargo feature `js-lazy-record-atoms`, off by default). With it, each record carries the strings of the atoms it uses and re-interns them on load, and the blob keeps no atom table.
  - It stays off until the reload bench measures it under the 5 % rule, against an estimated +30 to 40 % per body read.
  - It is a C define, so it enters `BUILD_ID` and the store key with no new key field.
- **Store format:** `code_cache.rs` `FORMAT` goes from 1 to 2 with chunk 1, the one card-format change of chunks 1 and 2. Chunk 1:
  - moves fields between header and body records;
  - puts every length of a record before its data, so that the record can be allocated as one block;
  - gives each pool entry its own length, so that a reload can skip kept entries one by one.
  - `BUILD_ID` already changes with any change to the fork's sources or defines.
  - Old entries are never read again (misses: the script compiles once more). There is no migration code. They leave only through the store's eviction, which takes class Cache before class Code (ADR 0024). Whether to sweep them sooner on the flash tier is open.
- **Gates for every chunk:**
  - store reads per push and per tap must not rise (380 and 598 at 125 entities, 488 and 802 at 500), atoms aside;
  - the P4 reload bench (`js-reload`, #126) may rise by at most 5 %;
  - the ha-fit peak in the TLSF replay (`tlsf_replay.c`, same budget before and after) must drop by at least 80 % of the chunk's measured saving;
  - ASan, plus test262 with forced and with stressed lazy loading, must show no difference from stock;
  - the identity tests must pass.

## Consequences
- **One rule replaces three exceptions** in ADR 0018: the pool is no longer always kept, generators and async functions are no longer always skipped, and the header is no longer whole.
- **Expected saving** at the ha-fit peak is about 2.3 to 2.5 MB with 2a and 4a (code-to-store.md, "Chunks"). The two flagged parts are open:
  - chunk 2's figure is an upper bound until the census is rerun with the recursive rule;
  - the atoms depend on their speed.
- **Calls get one more pointer load** (the record behind the stub). The JS corpus's event times in `cross-p4` (not gated) show it. Reloads also rebuild the pool entries that were given back, where today they skip the pool, and the reload bench measures that.
- About 200 `b->field` sites in `quickjs.c` change, all under `QJS_LAZY_FUNCTIONS`. With the define off, the C is stock.
- `Function.prototype.fileName`, `lineNumber` and `columnNumber` (fork getters) load the record, so on an evicted function they can now throw (the store unreadable, or out of memory), where they only read the header before.
- Old store entries compile once more after the update.

## Amendment 2026-12-07

The owner turned `js-lazy-record-atoms` on for the P4 boards, accepting the measured cost (body reload +63 %, about +25 to 65 ms per tap on the HA yardstick) for 0.55 to 0.58 MB at the peak. The 5 % rule above is waived for this flag; the `js-reload` baseline is re-written with it on.
