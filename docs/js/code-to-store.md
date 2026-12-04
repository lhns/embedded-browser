# Code to the store: what evicted code still holds in RAM

Date: 2026-12-04. Status: design and measured bounds; nothing built beyond a census. Owner's goal: less in RAM and more on the SD card, for every site, through **one storage layer** (the compiled-code store of j2-design section 21, SD then flash, PR #117), with no mapped partition and no second path. This replaces design C of [flash-code.md](flash-code.md) (ROM atoms and strings in a mapped partition).

Inputs: [flash-code.md](flash-code.md) (the code census, chunk 0), [ha-fit.md](ha-fit.md) (yardstick, "Code census (measured)"), [lazy-functions.md](lazy-functions.md) and ADR 0018, j2-design.md section 21 (the store), the fork's `quickjs.c` at the census pin (`lhns/quickjs-ng` `code-census`, `4e9bf70`).

## Short answer

Lazy bodies are already evicted and read back from the store. What an evicted function still keeps in RAM, and what each design takes off, measured on the composed row (`store,intl,idb,strips`, native Intl, compact arenas) at its floors (`page_heap` 30.5 MB at 125 entities, 31.5 MB at 500). MB is MiB, bytes the build's own (wasm32, the riscv32 layout).

| item | saving at the peak, 125 / 500 | at rest, 125 / 500 | htmx (end / rest) | store cost | effort |
|---|---|---|---|---|---|
| **2a. a template's raw strings shared with its cooked strings** (RAM only) | **0.46 / 0.46 MB** | 0.46 / 0.46 MB | 0 / 0 | none | 1 to 2 days |
| **4a. async and generator bodies evicted when no frame is suspended** | **0.44 to 0.47 / 0.44 to 0.48 MB** | 0.44 to 0.47 / 0.44 to 0.48 MB | 0 / 0 | one read per evicted body called again, as for any function | 2 to 3 days |
| **1. lean headers** (40 to 48 of 104 B per header without a body) | **0.66 to 0.79 / 0.66 to 0.79 MB** | 0.69 to 0.82 / 0.69 to 0.83 MB | 2.9 / 14.1 KB | about 10 B more per body read (estimated), no extra reads | 1 to 2 weeks |
| **3. atoms only evicted code uses, and the blobs' atom tables** | **0.55 / 0.55 MB** | 0.61 / 0.61 MB | 6.5 / 17.6 KB | +34 % bytes per body read (220 B on 643), no extra reads; interning on every read | 2 to 3 weeks |
| **2b + 4b. pool entries released with the body** (template objects, strings, nested headers) | **0.36 / 0.36 MB** (0.31 after 2a) | 0.41 / 0.41 MB (0.34 after 2a) | 0 / 12.1 KB | none: the pool is already inside the body's record | 1 week |
| all five, overlaps removed | **≈ 2.3 to 2.5 / 2.3 to 2.5 MB** | ≈ 2.5 to 2.6 / 2.5 to 2.6 MB | ≈ 9 / 40 KB | | 5 to 7 weeks |

htmx is the corpus page in `heap-cap-script --htmx` (its polling and three taps): it runs without a store (the blob in RAM), the same census applies; "end" is after its taps, not its heap's peak, and "at rest" after the host evicts every idle body.

- **Pool strings: what can go is the duplicate, not the template.** 316 of the 485 template objects in evicted functions' pools are held by another strong reference (Lit's template results) and 88 only through a weak reference (a `WeakMap` key), so releasing them would change identity a page can see; only 81 (0.08 MB) can go at the peak (2b). But 1 511 of the 1 513 raw strings equal their cooked string character for character and are separate copies: **0.46 MB** of the 0.76 MB of pool strings. One string can serve both (strings have no identity), so 2a takes them off whatever pins the template. 2a is not a store item, but it is the cheapest RAM in this doc.
- **The largest surprise is 4a:** async functions and generators are never evicted today (`JS_EvictFunctionBodies` skips every `func_kind` but normal), so 488 of their bodies, 0.47 MB, stay resident at the peak and at rest. 0.44 MB of that belongs to functions whose closure is already gone, so no frame of theirs can be suspended; the rest is evictable only while none is.
- **Atoms (3):** 7 233 atoms (0.33 MB with headers) are referenced only by the blobs' atom tables at the peak, 8 593 (0.39 MB) at rest. Releasing them needs each body record to carry its own atoms' strings, so the 0.21 MB of tables go too. No symbol or private atom sits in a blob table.
- **Store reads per interaction do not grow;** bytes do, mostly by item 3. These are record bytes, what QuickJS asks the store for; the store reads whole 1 KiB chunks into its 16 KiB window and checks each one's MAC (below). The push reads 380 bodies (98 KB) at 125 entities and the tap 598 (161 KB), at 500 entities 488 (114 KB) and 802 (192 KB); item 3 adds 28 and 67 KB to them at 125 (33 and 78 KB at 500), item 1 about 4 and 6 KB, 2a, 2b and 4b nothing, and 4a the async bodies the push or tap calls again.
- **Against the gap:** together about 2.3 to 2.5 MB at the peak, against 3.15 MB at 125 entities and 4.38 MB at 500 to the 24 MB line (flash-code.md). They do not close it alone; they are general (htmx gains 8 % of its JS heap at rest) and need no flash.
- **Recommendation and order:** 2a and 4a first (days each, 0.46 and 0.47 MB, no format change, can run in parallel), then 1 (the header split, which 3 and 4b build on), then 3 (a store-format change, the one with a speed risk), then 2b + 4b. Each is checked by the kill rule after it is built: at least 80 % of its measured saving on ha-fit's peak, and P4 event phases (`qemu js-bench speed`) no more than 5 % slower.

## What an evicted function keeps today

A lazy function is a header (`JSFunctionBytecode`, a GC object) plus a body read from the store on its first call and dropped by the host's eviction passes (lazy-functions.md). Eviction frees the bytecode, line table and `vardefs`, and the atom references of the bytecode. It keeps:

- the 104-byte header and its closure variables (one arena block);
- the constant pool, built at the first read and never freed (ADR 0018: identity of template objects and nested functions);
- every atom of the script, through the blob's atom table (`JSLazyBlob.atoms`), which holds a reference to each atom for as long as any function of the script lives;
- and, because they are skipped, the whole body of every async function and generator once called.

Measured at the peak, 125 entities: 18 693 headers, of which 17 310 have no body in RAM (14 663 never called); 3 455 pools, 2 647 of them belonging to evicted functions; 24 934 atoms in blob tables; 488 async or generator bodies.

## The census

`JS_ComputeCodeToStore` (fork branch `lhns/quickjs-ng` `code-to-store-census`, on top of `code-census`, all under `QJS_CODE_CENSUS`, so not compiled in by default) answers per item what it would free on the live runtime, at each census sample of ha-fit (the peak, after the load, after the push, at the end and at rest) and in htmx's run. Its scratch memory comes from the C library's `malloc`, outside QuickJS's and the measuring allocator's accounting, so the runs reproduce the census rows: 26.87 / 26.54 MB at 125 entities (26.86 / 26.53 in ha-fit.md) and 28.08 / 27.68 at 500, the same pressure counts, all checks passing.

- **Headers:** functions with and without a body, never-called stubs, the resident bodies by kind (normal, async or generator, top level).
- **Pools:** each slot by kind; for the template objects of evicted functions, whether both arrays have a reference count of 1 and no weak reference (releasable), or are pinned by a strong or a weak reference; strings with a count of 1.
- **Nested headers released with their parent's pool:** a header whose only reference is its parent's pool, where the parent is evicted or itself released (recursively), with its closure variables, pool and resident body.
- **Atoms:** per atom, its reference count against the references blob tables hold, and against those plus the released headers' and bodies' references. Equal means nothing else keeps it.
- **Per body read** (cumulative): reads, bytes, reloads and the pool bytes they skip, atom operands, distinct atoms per read and the bytes their strings would add (`JS_WriteString` encoding).

## 1. Lean headers (roadmap `js-lazy-header-trim`)

Split `JSFunctionBytecode` into a header that a function needs without its body and a body record allocated with the body (at the read, freed at the eviction). Offsets are the census build's (`offsetof`, wasm32, the ELF ABI riscv32 shares):

| field | offset | bytes | used without a body | goes to |
|---|---|---|---|---|
| GC header (refcount, type, mark, list link) | 0 | 16 | yes | stays |
| flag bits (12, plus 4 lazy) and padding | 16 | 4 | yes (`func_kind`, `has_prototype` at closure creation) | stays; the padding takes `cpool_count` as 16 bits |
| `byte_code_buf` | 20 | 4 | | becomes the `body` pointer |
| `byte_code_len` | 24 | 4 | no | body |
| `func_name` | 28 | 4 | yes: `js_closure` defines `name` | stays |
| `vardefs` | 32 | 4 | no | body |
| `closure_var` | 36 | 4 | yes: `js_closure2` captures the variables | stays |
| `arg_count`, `var_count` | 40 | 4 | no | body |
| `defined_arg_count` | 44 | 2 | yes: `length` | stays |
| `stack_size`, `var_ref_count` | 46 | 4 | no | body |
| `closure_var_count` | 50 | 2 | yes | stays |
| `cpool_count` | 52 | 4 | yes (GC marking of the pool) | stays, as 16 bits in the flags' padding |
| `realm` | 56 | 4 | yes (the body is read in it) | stays |
| `cpool` | 60 | 4 | yes | stays |
| `filename`, `line_num`, `col_num` | 64 | 12 | only `Function.prototype.fileName`, `lineNumber`, `columnNumber` (fork getters) | body; the getters load it |
| `source_len`, `pc2line_len`, `pc2line_buf`, `source` | 76 | 16 | no (`toString` and backtraces load or run the body) | body |
| `lazy_blob`, `lazy_off`, `lazy_len` | 92 | 12 | yes | stays |

- **The header becomes 56 B** (104 − 44 moved − 4 for `cpool_count` in the padding), the body record 44 B (a 48-byte block). A pool of more than 65 535 entries needs the 32-bit count: either such a function stays eager (only huge top-level functions come near it), or the count stays 32-bit for all and the header is 60 B, a 64-byte block, saving 40 B instead of 48. A header block is 104 + 8 B per closure variable, in 8-byte classes up to 128 B and 16-byte classes above, so the saving is 48 B on average (40 to 56 B per block).
- **Measured bound:** stubs × 48 B (× 40 B with a 32-bit pool count): 17 310 / 17 215 at the peak (125 / 500 entities): **0.79 / 0.79 MB** (0.66 / 0.66); 17 959 / 18 072 at rest: 0.82 / 0.83 MB (0.69 / 0.69). Loaded functions pay the same as today (header 56 + record 48). htmx: 61 stubs at the end of its taps (2.9 KB), 293 at rest (14.1 KB).
- **Store:** the moved fields are in the header record today (`JS_ReadFunctionSized` reads them from the parent's body), so they move to the body record: about 10 B (LEB128) more per body read, the same less per header (an estimate from the field list, not measured). No extra reads; the store format version changes, so old entries compile again once.
- **Risks:** a mechanical change at about 200 `b->field` sites under `QJS_LAZY_FUNCTIONS`; one more pointer load at call set-up. The getters for file and line read the store (rare). GC: none (the body record is not a GC object). test262 and the fork's suites, forced and stressed, as for ADR 0018.
- **Effort:** 1 to 2 weeks.

## 2. Pool strings

A function's constant pool holds the nested functions' headers, the template objects of its tagged templates (a frozen strings array and its frozen `raw` array), strings that are not atoms (regular expressions' source and bytecode), and numbers. It is built at the first read and kept, because a tagged template's object must be the same object every time its site runs (`evicted_bodies_reload_and_keep_template_identity` in `lazy.rs`).

Pool strings are 0.76 MB (the census, fractions of shared strings). Two things can go: the raw copies (2a), and the templates nothing else holds (2b).

### 2a. Raw strings shared with their cooked strings

A template object has a cooked array and a `raw` array; QuickJS creates a separate string for each element of each. They differ only where the source has an escape sequence (a backslash in the source). Measured: **1 511 of 1 513 raw strings at 125 entities (1 599 of 1 601 at 500) equal their cooked string, as separate copies held only by the raw array: 0.46 MB** at the peak and at rest. htmx has no tagged templates.

- **Design:** where the template object is built (the parser's template emission and the bytecode reader's template-object read), the raw element takes a reference to the cooked string when the two are equal. Strings are primitives without identity, so no program can tell.
- **Measured bound:** **0.46 / 0.46 MB** at the peak and at rest (125 / 500); it applies to pinned templates too, so it does not depend on Lit.
- **Store, risks, effort:** no store change (the record keeps both strings, or marks the raw one as "same"; either reads to the same RAM). A string compare per template element at read. test262's `String.raw` and template-literal tests. 1 to 2 days.
- **Not via the store:** this is a RAM item, not a store one; listed because it is the cheapest of all.

### 2b. Template objects and strings released with the body

**What can go:** a pool entry nothing else can reach. For a template object: both arrays have a reference count of 1 (only the pool) and no weak reference (`first_weak_ref` is NULL: no `WeakMap` key, `WeakRef` or `FinalizationRegistry` target). Then no program can tell a new object from the old one, so the entry is released at the eviction and read again with the body. A string with a count of 1 likewise. The test keeps `first`, so its template has a count of 2 and stays.

| templates in evicted functions' pools (125 entities) | peak | at rest |
|---|---|---|
| all, with their strings and arrays | 485, 0.74 MB | 601, 0.83 MB |
| releasable (count 1, no weak reference) | **81, 0.08 MB** | 137, 0.12 MB |
| pinned by another strong reference | 316 | 318 |
| pinned only by a weak reference | 88 | 146 |

- **The page holds its templates.** HA renders with Lit, which keys its template cache on the strings array; the census sees the pins (a second strong reference, or a weak one), not who holds them. What is left are most likely templates of branches that never rendered.
- **Measured bound:** templates plus strings with a count of 1: **0.10 / 0.10 MB** at the peak (125 / 500), 0.13 / 0.12 MB at rest; about half of it is raw copies, so 0.05 MB after 2a. htmx has no tagged templates (1.4 KB of strings at rest).
- **Store:** none. The pool is inside the body's record already (`lazy_off`..`lazy_len`); a reload skips it today (41 KB of pool bytes over 221 reloads at 125 entities). With released entries the reload reads it into a temporary pool and takes only the released slots: no extra read and no extra byte.
- **Risks:** identity, covered by the count and weak-reference test (add a `WeakMap` case to the identity test). Freeing during the eviction walk: freeing a GC object unlinks it from `gc_obj_list`, so the pass collects first and frees after the walk. test262's template-identity tests with forced eviction (`QJS_LAZY_STRESS`).
- **Effort:** shared with 4b (one mechanism: pool entries with a count of 1 released at eviction).

## 3. Atoms only evicted code uses (roadmap `js-lazy-atoms`)

`JS_ReadObjectAtoms` interns the whole atom table of a script when the script is read, and the blob keeps a reference to each atom while any function of the script lives. Atoms that only the blob tables hold are those only evicted code needs.

| atoms (125 entities) | peak | at rest |
|---|---|---|
| in some blob table | 24 934, 1.16 MB | 24 934, 1.16 MB |
| only blob tables hold them | **7 233, 0.33 MB** | 8 593, 0.39 MB |
| only blob tables and released headers (with 4b) | 573, 0.03 MB | 576, 0.03 MB |
| the blob tables themselves (4 B per entry) | 0.21 MB | 0.21 MB |
| symbols and private names in blob tables | 0 | 0 |

At 500 entities the same within 0.01 MB (7 184 and 8 579 atoms). htmx: 65 atoms (2.9 KB) at the end, 337 (14.1 KB) at rest, plus its 3.6 KB table.

**Design:** each body record carries the strings of the atoms it uses (its variables, atom operands and its pool's nested headers), and the blob keeps no atom table. A read interns them into a temporary index table, rewrites the operands as today (`put_u32`), and drops the table. Atoms then live exactly as long as a header or a loaded body uses them. The script's head interns only its own atoms.

- **Why not keep the table:** a released atom's slot is reused by another string, so a table of atom ids without references goes stale. A table of offsets into the head's atom section keeps 4 B per entry and needs an extra store read per missing atom.
- **Measured bound:** atoms only blob tables hold plus the tables: **0.55 / 0.55 MB** at the peak (125 / 500), 0.61 / 0.61 MB at rest; 0.03 MB more with 4b.
- **Store cost:** 18.4 distinct atoms per body read on average, 182 characters, 220 B as written strings, against 643 B per read today: **+34 % bytes, no extra reads**. Per interaction at 125 entities: the push +28 KB (on 98 KB), the tap +67 KB (on 161 KB); at 500, +33 and +78 KB. On the card the store reads whole 1 KiB chunks (`code_cache.rs`: a 16-chunk window, a MAC per chunk), so a 643 B record costs one card read of 1 to 2 chunks unless the window already holds them; a record 220 B longer crosses a chunk boundary about 0.2 times more often, so card bytes grow by roughly 13 % (about 0.2 KiB per read), and the number of card reads not at all. The store grows by the duplicated strings, about the same 34 % (the SD card has the room).
- **Cost of the rewrite:** today a read maps each operand through the table and takes a reference (34 operands per read). With per-record atoms it also hashes each distinct string and looks it up (`__JS_NewAtom`): about 18 lookups and 180 characters hashed per read, on top of parsing 643 B. A rough P4 figure (45 instructions per byte read, quickjs-emulated.md) puts this at up to +30 to +40 % per body read; reads are a part of an event's time, not all of it. This item is the one most likely to hit the 5 % rule; measure it in `qemu js-bench speed` first.
- **Risks:** atoms are not observable by identity, so re-interning is safe; symbols and private names must never be released (none in the tables, measured; the writer keeps them in the blob). The reader's atom table must accept strings mid-record. The store format version changes. QuickJS-ng's `tests.conf` and the test262 fast subset, plain, forced and stressed (`QJS_LAZY_FORCE`, `QJS_LAZY_STRESS`), as for ADR 0018.
- **Effort:** 2 to 3 weeks (writer, reader, head, blob, format version).

## 4. Other things that stay resident

### 4a. Async and generator bodies are never evicted

`JS_EvictFunctionBodies` skips every function whose `func_kind` is not normal, because a suspended generator or async call keeps a program counter into its code. So the body of every async function called once stays: **488 bodies, 0.47 MB at the peak and at rest (125 entities), 501 and 0.48 MB at 500**. 0.44 MB of it belongs to functions whose only reference is their parent's pool: no closure, so no suspended frame can exist. The census does not see frames, so the other 0.03 to 0.04 MB is evictable only for bodies with no suspended call: **0.44 to 0.47 MB**.

- **Design:** count the live frames per header (a 16-bit counter in the flags' padding, or in the header's slack): increment where `async_func_init` creates a frame, decrement where the frame is freed. Evict a non-normal body when its counter is 0.
- **Store cost:** an evicted async body is read again at its next call, like a normal one: one read and its record's bytes. The census cannot say how many of the 488 a push or a tap calls; at most all of them (about 0.5 MB, and an upper bound for a cold path).
- **Risks:** a missed decrement leaks a body (safe); a missed increment would evict a running generator's code (unsafe): cover with forced eviction (`QJS_LAZY_STRESS`) over test262's generator and async tests and the fork's suites.
- **Effort:** 2 to 3 days. No format change.

### 4b. Nested headers released with their parent's pool

A nested function's header lives in its parent's pool. Once the closures made from it are gone, the pool is its only reference. Released with the pool at the parent's eviction (2b's rule: count 1), it is read again from the parent's record when the parent runs.

- **Measured:** 1 785 headers at the peak (125 entities), 1 920 at rest; headers and closure variables 0.21 / 0.22 MB, their pools 0.05 MB, and pool arrays of kept functions whose every slot goes 0.01 MB: **0.26 / 0.26 MB at the peak** (125 / 500), 0.28 / 0.28 MB at rest. Their resident bodies (0.46 MB) are the async ones of 4a, counted there. htmx: 74 headers, 10.6 KB at rest.
- **Most headers stay:** 14 663 of the 17 310 bodiless headers were never called and belong to pools that stay, mostly because their closures live (class methods, module-level functions).
- **Store, risks, effort:** as 2b (one mechanism; 1 week for both). A released header loses its `called` mark; a header shared by two pools has a count above 1 and stays.

### Considered, not worth it

- **Top-level bodies** (no lazy locator): 246 bodies, 18 KB. Too small.
- **The store's MAC tables and read window** (0.11 MB, flash-code.md): 8 B per KiB of stored code and one 16 KiB window; they are what makes reading from the card safe and are the store's own.
- **Closure variables** (0.18 MB): needed to create a closure without reading the child's body; moving them to the body would cost a store read per closure creation.
- **Template objects' shapes:** 0.12 MB of shapes with a count of 1 belong to the 601 template arrays; they go with released templates (included above) and stay with pinned ones.

## Kill rule and how each item is checked

As in flash-code.md: after building, an item must lower ha-fit's composed peak by at least 80 % of its measured saving here, and the P4 speed suite's event phases may be no more than 5 % slower; plus no test262 or ASan difference against stock. The census gives bytes freed, not the peak lowered: a freed small block becomes a free arena slot until its arena empties, so the 80 % check is on the prototype's ha-fit peak, not on this census.

| item | 80 % of the measured saving at the peak (125 / 500) | speed risk |
|---|---|---|
| 2a | 0.37 / 0.37 MB | one string compare per template element read |
| 4a | 0.35 / 0.35 MB (from 0.44) | none expected (one counter per frame) |
| 1 | 0.63 / 0.63 MB (0.53 with a 32-bit pool count) | one load per call |
| 3 | 0.44 / 0.44 MB | interning per body read: the one to measure first |
| 2b + 4b | 0.25 / 0.25 MB (after 2a) | more work per eviction pass |

## Order to build

1. **2a and 4a** (days each, no format change, 0.46 and 0.47 MB; independent, two workers).
2. **1, lean headers** (the header split that 3 and 4b change next).
3. **3, per-record atoms** (store-format change; measure the P4 cost first, on a prototype of the reader alone).
4. **2b + 4b, pools released with the body** (after 1, on the same header).

1 and 3 both change the store format: build them in one format version if they land close together. 4a can run in parallel with 1.

## Rerun

On the fork branches `lhns/quickjs-ng` `code-to-store-census` (`68641ff`) and `lhns/rquickjs` `code-to-store-census` (`26566a6`, its submodule at it), and this repo's branch `code-to-store-census` (`bd3efda`: the `ha-fit-cts` and `htmx-cts` lines, the root workspace pinned at that rquickjs rev; measurement only, not for merge). The tapes are not committed (ha-fit.md). Build as ha-fit.md's Rerun with `--features ha-fit-native-intl,ha-fit-code-census`; one `ha-fit-run` priming the store uncapped, one at the floor (`--page-heap-mb 30.5` for 125 entities, `31.5` for 500), `--methods store,intl,idb,strips`; htmx: `heap-cap-script <any page> --htmx`. Each prints `ha-fit-cts at=peak|load|push|end|rest` with `name=value` pairs.
