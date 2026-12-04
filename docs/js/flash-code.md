# Code constants from flash: design

Date: 2026-12-04. Status: design; chunk 0 (the census) measured, nothing else built.

**Superseded in part (2026-12-04):** the owner wants one storage layer (the compiled-code store, SD then flash) and no mapped partition, so design C (ROM atoms and constant strings in a mapped partition) is superseded by [code-to-store.md](code-to-store.md), which takes the same atoms and strings off RAM through the store and sizes lean headers (A) on the same census. The same decision (no mapped partition) settles B, which this doc already recommended killing (below). ADR: [0023](../adr/0023-code-constants-from-flash.md) (Proposed). Goal (owner, 2026-12-03, `js-decide-memory-margin`): Home Assistant's frontend under a safe ~24 MB on the P4, through general mechanisms only. The owner approved building "code constants mapped from flash"; this doc sizes it before any fork work.

Inputs: [ha-fit.md](ha-fit.md) (yardstick, census bound 7), [lazy-functions.md](lazy-functions.md) and ADR 0018 (header plus body), [compact-arenas.md](compact-arenas.md) and ADR 0022, [ha-stock-real-host.md](ha-stock-real-host.md) ("Read-only data in mapped flash", PR #107), j2-design.md section 21 (the compiled-code store, PR #96), the fork's `quickjs.c` at the pinned rquickjs rev `b41dcfc`.

## Short answer

- **Chunk 0 is done: the census is measured** (ha-fit.md, "Code census (measured)"), on the composed row with native Intl, after compact arenas, at the peak and at rest, 125 and 500 entities. It replaces every number that used to be derived here. The derived figures were close; the constant strings are 0.76 MB (est. 0.3 to 0.5).
- **The 4.17 MB bound is mostly not mappable.** At rest it is `js_func_size` (2.35 MB at 125 entities, 2.37 at 500) plus `atom_size` (2.04 and 2.07). Most of the function part is the fixed `JSFunctionBytecode` of about 18 700 functions: 1.85 MB at 104 B each. That struct is a GC object that QuickJS writes (refcount, mark, list link, `called` bits, body pointers). Resident bodies are 0.59 MB at the peak and 0.47 MB at rest (bytecode 0.28 to 0.35, line tables 0.05 to 0.07, `vardefs` 0.15 to 0.20), because the page's pacer evicts idle bodies.
- **What a flash mapping can take, per category** (measured, 125 and 500 entities, peak and rest): constant header fields 1.14 MB (64 of 104 B per function), closure variables 0.18 MB, resident `vardefs` 0.15 to 0.20 MB, resident bytecode and line tables 0.33 to 0.44 MB. Atoms referenced by code are 1.17 MB with their headers (0.50 MB of it characters) and 0.19 MB of their slots in the atom array and hash table.
- **Only C reaches the 3 MB kill number, and C is built on B:**

| design | saving at the peak (125 / 500) | saving at rest (125 / 500) | notes |
|---|---|---|---|
| A. lean headers, RAM only | 0.59 to 0.79 / 0.59 to 0.79 MB | 0.62 to 0.82 / 0.62 to 0.83 MB | 36 to 48 B of 104 per stub |
| B. bodies and descriptors read in place from a mapped partition | **1.92 / 1.96 MB** | 1.81 / 1.83 MB | under 3 MB: fails its own rule |
| C. B plus ROM code atoms and constant strings | 3.12 to 4.04 / 3.16 to 4.09 MB | 3.00 to 3.92 / 3.02 to 3.95 MB | the low end puts only characters in ROM (atoms 0.50, strings 0.70 MB); the top also headers, slots and string headers |

  None reliably closes the gap to 24 MB: at the peak, with ESP-IDF's per-block cost, the composed page is 27.15 MB at 125 entities (3.15 MB over) and 28.38 MB at 500 (4.38 MB over). C covers the 125-entity gap even at its low end (3.12 MB) and the 500-entity gap not at all (4.09 MB at the top, 0.29 MB short).
- **B and C do not fit Home Assistant on the reference board.** Its store entry is about 7.3 MB. The P4 board has 16 MB of flash, with a 14 MB app slot holding a 9.0 MB image under a 12 MiB budget. A raw, mappable partition gets about 3.9 MB with a 12 MiB app slot. The current `storage` partition is 1.94 MB.
- **The firmware mounts no compiled-code store today.** The honest page needs 33.9 MB at the peak at 125 entities and 35.2 MB at 500 (`intl,strips`, requested bytes), 7.0 MB more than the composed row (6.4 MB with `idb`) (ha-fit.md, "Without a compiled-code store"). Code constants in flash would not help that row until it has a store: their saving comes on top of the store, whose partition would have to hold HA's 7.3 MB entry first.
- **Recommendation (the owner decides):** by the kill rule below B fails: its measured share at the peak at 500 entities is 1.96 MB, under 3 MB, and the flash room is not there. C needs B and its extra (1.2 to 2.1 MB) is what only ROM atoms and ROM strings would give; that needs a design of its own (chars in flash without mapped bodies), which this doc does not size. A (lean headers) passes its own criterion (0.5 MB measured) and is the simplest design with most of the saving that needs no flash.

## Where 4.17 MB came from

- `tools/measure/src/ha_fit.rs` prints `ha-fit-census` from `QuickJsHost::memory_report` (`crates/embedded-browser-js/src/host/stats.rs`). That evicts every idle body and collects, then calls `JS_ComputeMemoryUsage`, so it is an at-rest figure.
- **ha-fit.md, method 7 and the census bounds table:** "QuickJS function records + atoms (upper bound)". That is 2.22 + 1.91 = 4.13 MB at 125 entities and 2.23 + 1.94 = **4.17 MB** at 500.
- **What the fork's `JS_ComputeMemoryUsage` counts:**
  - `js_func_size` is, per function: `sizeof(JSFunctionBytecode)`, plus resident `vardefs`, plus constant-pool slots, plus closure variables, plus `source_len + 1` (`compute_bytecode_size`).
  - Bytecode (`js_func_code_size`) and line tables are reported apart: 0.28 MB and 0.05 MB (ha-stock-real-host.md, census table).
  - `atom_size` is the atom array, the hash table, and each live atom's `JSString` header plus characters.
- **ha-fit.md already flagged it:** "A large share of the bound is GC-managed records and atoms that come from data". PR #107 estimated an "immortal read-only data in flash" patch at 1.5 to 2 MB (ha-stock-real-host.md). This doc splits the bound per category.

## What QuickJS holds for code, by category

The 32-bit struct sizes come from compiling the fork's `quickjs.c` (rev `b41dcfc`) for i686 with the board's defines (`NDEBUG`, `QJS_COMPACT_ARENA`, `QJS_LAZY_FUNCTIONS`):

| struct | bytes |
|---|---|
| `JSGCObjectHeader` | 16 |
| `JSFunctionBytecode` | 104 |
| `JSString` | 20 |
| `JSVarDef` | 20 |
| `JSClosureVar` | 8 |

GCC `-m32`, the ELF ABI that riscv32 and wasm32 share for these structs. MSVC's i686 ABI gives 108 and 20 (it does not pack the enum bit-field), so it is not the reference. Before compact arenas (PR #109) the GC header was 8 B and `JSFunctionBytecode` 96 B; ha-fit's 2.23 MB is from that build (PR #106).

Measured census (ha-fit.md, "Code census (measured)"): the composed row with native Intl, `page_heap` 30.5 MB (125 entities) and 31.5 MB (500), wasm32, struct sizes of the build (104, 20, 8, 20 B). MB means MiB.

| category | measured, MB: 125 peak / rest, 500 peak / rest | read-only after load? | mappable | needs |
|---|---|---|---|---|
| function headers: 18 692 / 18 818 × 104 B | 1.85 / 1.85, 1.87 / 1.87 | no. GC header (refcount, type, mark, list link: 16 B), `called`/`on_stack`/`writing` bits, `realm`, five body pointers, `lazy_blob` | **1.14 / 1.14, 1.15 / 1.15**: 64 of 104 B per function move to a flash descriptor (names, counts, flags, file, line, column, lengths, store offsets) | header split (B) |
| closure variables (8 B each) | 0.18 | yes, but they hold runtime atom ids | 0.18 | B |
| resident `vardefs` (20 B each) | 0.18 / 0.15, 0.20 / 0.15 | yes, with runtime atom ids | 0.15 to 0.20 | B |
| constant-pool slots (8 B each) | 0.16 | no: runtime `JSValue`s (nested functions, template objects) | 0 | |
| bytecode of loaded bodies | 0.35 / 0.28, 0.37 / 0.29 | **no as stored:** the reader rewrites every atom operand to this runtime's atom (`JS_ReadFunctionBytecode`, `put_u32`). No opcode writes the buffer after that (no inline caches) | 0.28 to 0.37 | blob-local atom operands (B) |
| line tables (pc2line) | 0.07 / 0.05, 0.07 / 0.06 | yes | 0.05 to 0.07 | B |
| source | 0 | | 0 | (not kept) |
| atoms by code, headers (24 934 / 25 036 × 20 B) | 0.67 | no: `ref_count`, `hash_next`, `first_weak_ref` | 0, or the headers with a fixed ROM range | C |
| atoms by code, characters | 0.50 | yes once interned | **0.50** | C |
| atoms by code, slots in the array and hash table | (0.19 of the 0.28) | no | 0.19 with a fixed ROM range | C |
| all other atoms (7 864 / 8 627): headers 0.21 to 0.23, characters 0.38 to 0.39 | 0.59 to 0.62 | | 0: data atoms, not code | |
| constant strings in constant pools, mostly tagged templates' cooked and raw strings (3 466 / 3 649), headers and characters | **0.76 / 0.77** (0.70 of it characters); the 601 / 618 template objects holding them 0.09 / 0.10 | refcounted `JSString`s in frozen arrays | 0.70 characters, 0.76 with headers, as ROM strings | C |
| lazy blobs' atom tables (251 blobs, 56 000 entries × 4 B) | 0.21 (counted in RAM above) | | stay, in B (blob-local indices) | |
| the store's MAC table and read window | 0.11 | | ~0.02 (the 16 KiB window per stored blob) | B |

- **At the peak** the bodies resident are 1 372 of 18 692 (125 entities) and 1 593 of 18 818 (500): 0.59 and 0.62 MB, against 734 and 747 at rest. The fork counts the resident body bytes (code, line tables, `vardefs`) at every read, eviction and free, and its high-water mark is 1.76 MB at both sizes, so the pacer and the eviction passes keep the peak well under what a session reads (3.28 MB, j2-design section 21). An **uncapped** cold run of 125 entities keeps 11 258 bodies (1.80 MB) resident at the end; the cap, not the design, sets B's share at the peak.
- **Sums** (measured; B = 64 B × headers + closure variables + resident `vardefs` + bytecode + line tables; C's low end adds the code atoms' characters, its high end their headers, their slots in the atom array and hash table, and the constant strings; A = 36 to 48 B × the functions without a body):

| design | what it takes | saving at the peak, 125 / 500 | at rest, 125 / 500 |
|---|---|---|---|
| A | 36 to 48 of 104 B per header, kept in RAM but allocated only with a loaded body (17 320 and 17 225 stubs at the peak) | 0.59 to 0.79 / 0.59 to 0.79 MB | 0.62 to 0.82 / 0.62 to 0.83 MB |
| B | 1.14 + 0.18 + 0.18 + 0.35 + 0.07 (125 peak) | **1.92 / 1.96 MB** | 1.81 / 1.83 MB |
| C | B + code atom characters 0.50 and string characters 0.70 (low), or atoms 1.17 + slots 0.19 + strings 0.76 (high) | 3.12 to 4.04 / 3.16 to 4.09 MB | 3.00 to 3.92 / 3.02 to 3.95 MB |

  C's low end puts only the characters of code atoms and constant strings in ROM (external characters), its top end also their headers and slots. Both assume every code atom and constant string is in ROM; C is 1.2 to 2.1 MB over B.
- **Against the derived figures:** B was derived as 1.7 to 1.9 MB at rest (measured 1.81 and 1.83), A 0.6 to 0.9 (0.62 to 0.83), C 2.2 to 3.5 (2.30 to 3.22). Constant strings are 0.76 MB (derived up to 0.5), which lifts C's range; the code-atom characters are 0.50 MB, inside the derived 0.45 to 0.6.

## Device facts that shape every flash design

- **No demand paging.** An access to an unmapped MMU entry is a cache error interrupt that IDF panics on, on both chips (ha-stock-real-host.md). Everything QuickJS may read in place must be mapped, resident in flash and verified before the first pointer into it is handed out.
- **Only flash maps:** `esp_partition_mmap` with 64 KB pages. The SD card cannot be mapped. FAT over wear levelling (the S3's `storage`, `store::mount_flash_store`) scatters a file over remapped sectors, so a mapped store needs a raw partition with its own layout.
- **MMU budget, ESP-IDF v5.5.5 `soc_caps.h` and `ext_mem_defs.h`:**
  - **P4:** one MMU per memory (`SOC_MMU_PER_EXT_MEM_TARGET`), 1 024 entries × 64 KB for flash and as many for PSRAM. The app maps about 140 entries (a 9 MB image), so a 4 MB partition (64 entries) mapped once at boot costs nothing that PSRAM or code needs.
  - **S3:** one shared MMU, 512 entries, and a 32 MB data window for PSRAM (8 MB), the app's `.rodata` and any mapped partition.
- **Flash room:**
  - 16 MB on every board. The factory slot is 14 MB, and the image is 9.02 MB on `p4-function-ev-real` (PR #108) against a 12 MiB budget.
  - A raw partition gets about 3.9 MB with the app slot cut to 12 MiB, and about 7 MB only with it cut to about 9 MB, which leaves the current image no margin.
  - HA's store entry is about 7.3 MB.
- **Writes** erase 4 KB sectors, wear the flash (about 100 000 cycles per sector), and suspend the flash cache. That stalls the CPU on code that runs from flash and on mapped reads; PSRAM shares the P4's L2.
- **Reads:** flash misses are about 10× slower than PSRAM misses on the P4 (QSPI 80 MHz against hex PSRAM 200 MHz; ha-stock-real-host.md). Bytecode executed from flash competes with the firmware's own code in the shared cache.
- **Trust:** QuickJS does not validate bytecode, so whatever it reads in place must carry the store's MACs (j2-design section 21). Only our firmware writes the partition.

## Alternatives

### A. Lean function headers (RAM only)

- **What:** split `JSFunctionBytecode` into a resident header and a body record that is allocated with the body (read on first call, freed on eviction), in the lazy fork.
- **What stays in the header:** what a function needs without a body:
  - GC header, flags, `func_name`, `defined_arg_count`, `closure_var_count` and `closure_var` (closure creation);
  - `cpool_count` and `cpool` (they stay for identity, ADR 0018);
  - `realm` and the store's `lazy_blob`, `lazy_off` and `lazy_len`;
  - one `body` pointer.
- **What moves to the body record:** `byte_code_buf` and `byte_code_len`, `vardefs`, `arg_count`, `var_count`, `stack_size`, `var_ref_count`, `pc2line_buf` and `pc2line_len`, `source` and `source_len`, `filename`, `line_num` and `col_num`. These are all read only by a running or loaded function: calls, backtraces, `toString`, the writer.
- **Readers to keep in mind:** the fork's `Function.prototype` getters `fileName`, `lineNumber` and `columnNumber` read `filename`, `line_num` and `col_num` without a body (ADR 0018 keeps them in the header for this). Either they stay in the header, or the getters load the body first.
- **Size:** 104 → 56 to 68 B on 32-bit. Moving only the call-time fields saves 36 B; moving the debug fields too saves 48 B. The stubs that hold no body (most of the ~18 900) save that each, **0.6 to 0.9 MB** at rest on HA. Loaded functions pay about the same as today.
- **Cost:** a mechanical change to every `b->field` access in `quickjs.c` (about 200 sites), all under `QJS_LAZY_FUNCTIONS`. One more pointer load when a call is set up. No flash, no new trust surface, every site.
- **lazy-functions.md** lists it as an open item ("Header size").

### B. Mapped code store: bodies and descriptors read in place

- **What:** compiled-code entries live in a raw flash partition that is mapped once at boot. A function's header becomes a small RAM stub that points to a read-only descriptor in the mapping. A loaded body's bytecode, line table and variable definitions are used in place instead of copied.
- **Saving:** about **1.7 to 1.9 MB** at rest (A's fields and the rest of the constant header, closure variables, resident code).
- **Changes in the fork:**
  - **Position-independent bytecode:** atom operands stay blob-local indices, and the interpreter maps them through the blob's atom table (`JSLazyBlob.atoms`, already in RAM and already holding a reference to every atom of the blob). That is one more load per atom operand, at the 18 `atom = get_u32(pc)` reads in the interpreter. Eviction no longer frees atoms from the bytecode; the blob's table holds them.
  - **Descriptor and stub:**
    - The stub (about 40 B) holds the GC header, the mutable bits, `realm`, `lazy_blob`, a descriptor pointer, `cpool` and a body pointer.
    - The descriptor is the function's header record in the store, in a fixed little-endian layout with blob-local atom indices for the name, the file and the closure-variable names.
  - **Bodies:** a body in a mapped and verified range is not copied. `byte_code_buf`, `pc2line_buf` and `vardefs` point into the mapping. Only the constant pool, which holds runtime values, is built in RAM.
- **Store:** a new `BlobStore` on a raw partition (below), with `PinnedBlob::map` returning verified bytes.
- **Cost:** weeks of fork work in the interpreter's hot path, plus a new store and a partition change. It does not fit HA on the reference board's flash.

### C. B plus ROM code atoms

*Superseded by [code-to-store.md](code-to-store.md) (items 2 and 3): atoms and pool entries released with the body and read back from the store, no mapping.*

- **What:** the blob's atoms become immortal and are never refcounted, like the predefined atoms below `JS_ATOM_END`.
  - Either as atoms whose characters stay in the mapping (a new external-characters string kind: a RAM header with a pointer, saving the characters);
  - or as a fixed atom range reserved at runtime start, with the hash chains built per blob.
- Constant strings in constant pools would become immortal ROM strings the same way.
- **Saving:** 2.2 to 3.5 MB at rest; the top needs every code atom and constant string in ROM.
- **Cost:**
  - A flag test in `JS_DupAtom`, `JS_FreeAtom` and the string dup and free paths, the hottest code in the interpreter.
  - Atoms from a later script must find these by hash.
  - Every place that turns a string into an atom in place must leave ROM strings alone.
  - PR #107's estimate: "weeks of fork work for at most about 2 MB".

### Rejected: a mapped store that copies bodies

The simplest flash use is to keep the store's entries in a mapped partition and copy each body into RAM as today. It saves only the read window (16 KiB per stored blob) and the SD I/O. That is a reason to put a small site's store in flash when a board has no SD card, not a memory method.

### Rating

| | A. lean headers | B. mapped bodies and descriptors | C. B + ROM atoms |
|---|---|---|---|
| saving at the peak, 125 / 500 (measured) | 0.59 to 0.79 MB | 1.92 / 1.96 MB | 3.12 to 4.04 / 3.16 to 4.09 MB |
| saving at rest, 125 / 500 (measured) | 0.62 to 0.82 MB | 1.81 / 1.83 MB | 3.00 to 3.92 / 3.02 to 3.95 MB |
| fits HA on the 16 MB P4 | yes (no flash) | no: 7.3 MB entry against ≤ 3.9 MB partition | no |
| fork work | 1 to 2 weeks, mechanical | 4 to 6 weeks: interpreter, reader, writer, a store, a partition | B + 3 to 4 weeks in the refcount paths |
| speed risk | none measurable (one load per call) | atom operands +1 load; code read through the flash cache | flag test on every dup and free |
| new trust surface | none | in-place reads of MAC-checked flash | the same |
| flash wear and budget | none | partition writes on store misses; the app slot shrinks to 12 MiB | the same |
| S3 | same code | opt out | opt out |
| **verdict** | under 3 MB, cheap, general; passes its 0.5 MB criterion; owner's call | **fails its rule:** 1.96 MB at the peak at 500 entities is under 3 MB, and it does not fit the flash; recommend kill | ≥ 3 MB, but only on top of B (1.2 to 2.1 MB over it); with B failing, recommend kill unless the owner wants a ROM-atoms-and-strings design without mapped bodies |

## Recommendation

1. **Chunk 0 is done** (measured, above and in ha-fit.md).
2. **Recommend killing B** by the rule set before the measurement (the owner decides): B's measured share at the peak at 500 entities is **1.96 MB**, under 3 MB, and the owner's flash room is not there (HA's entry 7.3 MB against at most 3.9 MB). C adds 1.2 to 2.1 MB (atom and string characters, 0.50 and 0.70 MB, up to their headers and slots) and reaches 3 MB (3.16 to 4.09 MB at the peak at 500 entities), but it is built on B's position-independent bytecode and store; ROM atoms and strings without mapped bodies would be a separate design, to be sized if the owner wants one.
3. **A is the owner's call:** 0.59 to 0.79 MB at the peak (0.5 MB is its own bar), RAM only, a mechanical change to the fork's header, to be checked against the P4 speed suite (within 2 %).
4. **Tell the owner:** the gap to 24 MB is 3.15 MB at 125 entities and 4.38 MB at 500 (peak, per-block cost). C's 3.12 to 4.04 / 3.16 to 4.09 MB closes the first and nearly the second only at its top end and with the whole flash design behind it. The firmware needs a compiled-code store first: without one the page is 6.4 to 7.0 MB higher (ha-fit.md).

## B in detail (if chunk 0 qualifies it)

### Mutable headers
- **Nothing in the mapping is ever written.** The refcount, GC type, mark and list link stay in the RAM stub, which is a normal GC object as today. So do `called`/`on_stack`/`writing`, `realm`, the constant pool and the body pointers.
- **Descriptors and bodies are plain bytes** that the stub points to. They are freed with the stub's blob reference, not individually.
- **The blob's atom table** (RAM, 4 B per atom, already there) holds the references that bytecode, descriptors and `vardefs` used to hold one by one.

### Filling the mapping
- **Written by the compiled-code store, not per page load.** The entry is the lazy blob of j2-design section 21 with its header and MACs. Today it goes to the `BlobStore` on a compile miss.
- **New store:** `MappedStore` in `embedded-browser-esp` (feature `store-mapped`), over a raw partition (`data`, custom subtype `0x40`, label `ebcode`).
  - **Layout:** a log of entries, each aligned to a 4 KB sector, with a small directory of key, offset, length and generation. The directory is in two sectors written alternately, each with a MAC.
  - **Writes:** a miss appends; the store erases ahead of the write pointer only sectors whose entries are unpinned.
  - **Mapping:** the whole partition is mapped once at boot (`esp_partition_mmap`, one call, 64 entries for 4 MB on the P4). There is no per-page MMU churn, and every mapped address stays valid while the program runs.
- **It implements `BlobStore`:**
  - `pin` and `put_parts` as `FolderStore` does;
  - plus `PinnedBlob::map(offset, len) -> Option<&[u8]>`, defaulting to `None`. `FolderStore` and SD stores keep `None` and the copy path.
- **Fork API:** `JSLazySource` gains `map(opaque, offset, len) -> const uint8_t *`, optional. Used when set; otherwise `read` copies as today.

### Lifetime and MMU budget
- **The mapping lives for the program; an entry lives while pinned.** A pin lasts as long as any function of the blob lives, as today. While pinned, the store neither erases nor rewrites the entry's sectors, so no pointer into it can go stale.
- **P4:** about 64 flash MMU entries out of 1 024, none taken from PSRAM.
- **S3:** off (below).

### Verification: once at map time, then trusted
- **At write:** the MACs are computed over the RAM copy before the write, as now. The writer then reads the written range back through the mapping and checks it, catching a failed program or erase.
- **At first use per load:** when a body or descriptor range is first handed to QuickJS, its 1 KiB chunks are checked against the entry's MAC table (in RAM, 8 B per KiB, as now). A bitmap (1 bit per KiB) remembers the checked chunks for the pin's life. The head (atom table and top-level body) is checked at `load` as today.
- **Why this is sound (time of check, time of use):**
  - The partition changes only through our own writes: the firmware's store code, or a reflash over USB while the program is not running.
  - The store never writes a sector that holds a pinned entry, and every pointer QuickJS gets is into a pinned entry.
  - So bytes checked after the pin stay the checked bytes until the unpin.
  - A reflash restarts the program, which drops every pin and every bitmap.
  - Unlike SD (j2-design section 21), no read after the check can return other bytes, so a check per pin is enough.
- **Not covered:** a flash bit flip after the check (NOR retention errors are below the failure rates the firmware already accepts for its own code), and an attacker who rewrites flash while the device runs (they can rewrite the app too; secure boot and flash encryption are the board's choice).

### Eviction and reuse across page loads
- **Entries are keyed as today** (build id, format, options, name, source), so a later load of the same scripts maps the same entries and compiles nothing.
- **Eviction is least recently used among unpinned entries,** by a use counter kept in the directory and written at most once per page load.
- **One entry per stored blob.** The same script on two pages shares it.

### The S3 opts out
- **Feature off** (`store-mapped`, `js-flash-code`). The engine falls back to the copy path, as with SD or `FolderStore`.
- **Why:** the S3's shared MMU and its 32 MB data window hold its 8 MB of PSRAM and `.rodata`. Its 1.9 MB FAT `storage` is the compiled-code store today. It runs no HA-sized site.
- **The fork's C is the same on both chips:** without `map`, nothing changes.

### Flash wear and budget
- **Wear:**
  - A site writes its entries once per version of its code. HA writes about 7 MB per frontend release (monthly), so a 4 MB partition sees well under one erase per sector per week.
  - Pages that compile new code every load (cache-busting inline scripts) are the risk. Two limits cover them:
    - an entry is written on the second miss of its key within a boot (the first miss only records the key in RAM);
    - writes are capped at the partition's size per boot and per day.
  - At 100 000 cycles a sector then lasts decades.
- **Cache stalls:** writes happen in the store's idle hook between frames, one 4 KB sector program at a time (an erase and program of 4 KB takes tens of ms). They never happen during a script's run.
- **Budget:** the app slot shrinks from 14 MB to 12 MiB (= `budget.toml`'s 12 MiB). That leaves about 3.9 MB for `ebcode` and `storage` together. The size gate keeps checking the image against 12 MiB. No `budget.toml` change.

### Fallback when flash is full
- **A miss that does not fit** after evicting every unpinned entry goes to the next store in a chain: SD if the board has one, else the blob in RAM, as without a store. The page loads either way.
- **Per body:** a range that is not in a mapped, checked entry is copied (`read`), as today. So B degrades to today's behaviour, never to a failure.
- **A failed check** at first use throws `function body unavailable`, stops the page's scripts and drops the entry, as j2-design section 21 does for SD.

## Chunk 0: measuring before building (done, 2026-12-04)

Run on the host build only, with no change to the fork's behaviour. What was built:

- **Fork** (`lhns/quickjs-ng` branch `code-census`, `QJS_CODE_CENSUS`, off by default and not compiled in; ADR 0009 amendment): `JS_ComputeCodeCensus(rt, JSCodeCensus *)` walks the GC list like `JS_ComputeMemoryUsage` and reports headers and their count, closure variables, resident `vardefs`, constant-pool slots and strings, resident bytecode, line tables and source, the lazy blobs' atom tables, and the atoms split into those code refers to (function names and files, variables, closure variables, atom operands of resident bytecode, every lazy blob's atom table), all the others and the predefined ones, as headers, characters and the array and hash table. The resident body bytes (code, line tables, `vardefs`) are a counter with a high-water mark, updated at body read, eviction and free.
  - Not built as planned here: the "constant header bytes" are not a field (64 of 104 B per header is the design's figure), and the counter lives in the runtime, not in `JSLazyStats`.
- **Host:** `QuickJsHost::code_census()` (feature `js-code-census`), without evicting first.
- **`ha-fit-run`** (feature `ha-fit-code-census`): a census whenever the allocator's peak has grown by 32 KB since the last (so the last is the census at the peak, to a tick), one at the end of the scenario before the eviction, one at rest, and a table. `measure ha-fit` prints them with the answer's output.
- **Run** on the composed row, native Intl, compact arenas, 125 and 500 entities (ha-fit.md "Rerun"; wasm32 under Node 26 in a Linux container, tapes on a local disk), and on two rows without a store.
- **Result:** the tables above; the verdicts are under Recommendation.

## Kill criteria

- **B:** measured B share at the peak < 3 MB on the composed row at 500 entities (**met: 1.96 MB**, with 0.62 MB of bodies read at the peak instant). Or no flash room: the owner keeps 16 MB boards and a 12 MiB app slot, so HA's entry cannot be mapped.
- **B, after building, before merge:**
  - the P4 speed suite (`qemu js-bench speed`) event phases slower by more than 5 %;
  - or ha-fit's peak not lower by at least 80 % of the measured share;
  - or any ASan or test262 difference from stock.
- **C:** B killed (follows if the owner accepts the B verdict), or C's extra share < 1 MB measured (not met: 1.2 to 2.1 MB).
- **A:** measured saving < 0.5 MB (not met: 0.59 to 0.79 MB at the peak), or the P4 speed suite slower by more than 2 % (not measured).

## Implementation chunks

Chunk 0 gates everything.

| chunk | what | parallel with | done when |
|---|---|---|---|
| 0. census | as above | none (gate) | **done:** measured tables at peak and at rest, 125 and 500; owner decision |
| A1. lean headers (fork) | split `JSFunctionBytecode` into header and body record under `QJS_LAZY_FUNCTIONS` | B1, B2 (other files) | QuickJS-ng `tests.conf` and the test262 fast subset equal stock, plain, forced and stressed, x86_64 and i686; ASan (arenas bypassed, and `QJS_ARENA_ASAN`) no report; `cargo test -p embedded-browser-js` with and without features; ha-fit composed 125 and 500 at least 0.5 MB lower at rest; P4 QEMU speed suite within 2 % |
| B1. position-independent bytecode (fork) | blob-local atom operands, the interpreter's lookup through `JSLazyBlob.atoms`, eviction without atom frees, writer and reader | A1 | the same fork suites, forced and stressed, and ASan; host callgrind on `test_builtin.js` and compiling htmx within 3 % |
| B2. mapped store (esp, core) | `PinnedBlob::map`, `MappedStore` over a raw partition (log, directory, pins, write limits, read-back check), host `MappedStore` over a file for tests, P4 partition table with `ebcode` and a 12 MiB app slot | A1, B1 | unit tests: pins block erase, a full partition falls back, a changed byte fails its first check, a power cut mid-write (truncated sector) leaves the directory consistent; P4 QEMU boots with the partition mapped; size gate passes |
| B3. in-place bodies and descriptors (fork + `lazy.rs`) | `JSLazySource.map`, stub plus descriptor, bodies pointing into the mapping, the checked-chunk bitmap | after A1 (it builds on the header split) and B1, B2 | the fork suites with a forced mapped source (`QJS_LAZY_FORCE` with a map callback over the blob); `store_tests.rs` cases for mapped reads; ha-fit composed with a mapped `FolderStore` stand-in at least 80 % of chunk 0's B share lower at the peak; P4 QEMU `js-bench` with the mapped store, speed within 5 % |
| C1. ROM atoms | only if C survives chunk 0 | after B3 | as B3, plus test262 on atoms and symbols forced through ROM |

- **What can run in parallel:** A1, B1 and B2 touch different code (the fork's header struct, the fork's interpreter and reader, Rust and the board), so they can run as three workers.
- **Where they clash:** A1 and B1 both edit `quickjs.c` (the header, and the interpreter and reader), so they need one rebase order, A1 first.
- **B3 is the integration chunk.**

## Open questions for the owner

1. **The kill rule:** confirm that the 3 MB rule applies to the measured share at the peak (chunk 0), not to the 4.17 MB census bound. By it B fails (measured 1.96 MB at the peak at 500 entities); C is built on B.
2. **Flash room for B:**
   - Is a board with 32 MB of flash an option?
   - Or can the app slot be cut to about 9 MB? The image is 9.0 MB today, so that is unrealistic.
   - Or should B map only the part of HA's entry that fits, with the rest on SD? That needs promotion of hot bodies, which this design does not include.
3. **A (0.6 to 0.9 MB, RAM only):** build it although it is under 3 MB, as compact arenas (1.3 MB) were?
4. **The rest of the gap to 24 MB** (3.4 to 4.6 MB): code constants cannot close it. Candidates for a separate census-first look:
   - strings, 2.44 MB at rest, mostly run-time data;
   - the arenas' free slots, about 2.7 MB composed (ha-fit.md, Pricing; fragmentation);
   - Lit's template caches and component trees;
   - the remaining "lazy atoms" item, about 0.3 MB (lazy-functions.md).
5. **The tapes:** found in a session scratch folder and used for chunk 0. They are not committed (they hold HA's frontend); keep a copy if the census is to be rerun.
6. **The SD card on the P4:**
   - The composed row's 7.6 MB "compiled code in the store" assumes a store of at least 7.3 MB.
   - The P4 boards' `storage` partition is 1.94 MB, and only the S3 mounts a store today.
   - Is the P4's SD slot the store for HA? Otherwise even the composed row does not hold on the device.
