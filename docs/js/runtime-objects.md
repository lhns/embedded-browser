# Run-time objects: what they are, and what would shrink them

Date: 2026-12-07. The question: on the Home Assistant yardstick (ha-fit.md, "What is left at the peak"), JS objects, properties and shapes are the largest memory items: objects 3.65 / 3.89 MB, properties 2.02 / 2.19, shapes 1.22 / 1.28 at 125 / 500 entities, and the node wrappers 0.70 / 0.72. What are they, and does a generic mechanism shrink them? Home Assistant is only the yardstick; every mechanism here is generic.

## Short answer

- **Every live GC object, counted** at the peak and at rest by a measurement-only fork build (method below). At the peak, 125 / 500 entities:
  - **80 000 / 85 350 objects, 3.66 / 3.91 MB** of object blocks. Every object is **48 bytes**.
  - **Property arrays 2.03 / 2.21 MB**, shapes 1.24 / 1.31 MB, fast-array values 0.29 / 0.31 MB.
  - Not in ha-fit.md's rows: **closure variables 1.28 / 1.31 MB** (32 800 / 33 600 var refs at 32 B, and the closures' var_refs arrays, 0.28 / 0.29 MB), and **Map/Set records 0.66 / 0.69 MB**. `JS_ComputeMemoryUsage` counts neither (it overwrites the var refs it adds, and counts Map state as a block of size 0).
- **What they are** (125 entities, the peak; object + properties + attached blocks):
  - **closures 2.50 MB** (34 300; 2.4 own properties each, `length` and `name`, plus `prototype` for 9 500), and their 32 800 var refs 1.00 MB;
  - **plain objects 2.10 MB** (23 700, 4.7 properties on average; JSON.parse made 0.31 MB of all objects);
  - **arrays 0.88 MB** (10 400; 87 % fast);
  - **Map/Set 0.84 MB** (3 000; 10 800 records);
  - **host-class objects 0.32 MB** (4 390, of them 4 212 node wrappers), plus the host's 72-byte cell per wrapper;
  - Promises and their functions 0.21 MB; everything else under 0.05 MB per class.
- **Ranked generic mechanisms**, measured at the peak (125 / 500 entities):
  1. **Objects 40 bytes instead of 48 on 32-bit: 0.61 / 0.65 MB.** The 8 bytes are padding: the object's union holds a NaN-boxed `JSValue`, whose `uint64_t` is 8-aligned on wasm32 and riscv32 (not on i686, where QuickJS's objects are already 40). Stored as two 32-bit words, the union is 4-aligned and 12 bytes. It avoids the allocation, so it shows in full at the peak.
  2. Property arrays sized to their use: at most 0.32 / 0.34 MB, of which 0.14 / 0.15 MB is the two slots every object without properties gets.
  3. Var refs 24 instead of 32 bytes: 0.25 MB, but on the hot path of every closure-variable access.
  4. Node wrappers dropped when unreferenced: at most 0.27 MB, freed later rather than avoided, and it touches DOM identity.
  5. Shapes: 0.17 MB at most (one-object shapes' hash tables at load 1); array capacity slack 0.03 MB. Not worth it.
- **Built: design 1** (it alone clears the 0.4 MB bar, and it is generic and low-risk). **TLSF peak −0.62 MB at 125 entities and −0.68 MB at 500, at rest −0.63 / −0.65; floors one step lower (25 and 26 MB).** The new baseline: TLSF peak 23.44 / 24.45 MB. J2 peaks fall 9 to 16 KB. Details in "Design 1, built and measured".

## Method

**Instrumentation (measurement only, not for merge).**
- Branches: fork `lhns/quickjs-ng` `runtime-objects-census` (`6e09b04`, on the string census of runtime-strings.md) and `lhns/rquickjs` `runtime-objects-census` (`33abfcf`); this repo `runtime-objects-census` (`fd03981`), the dump calls and `tools/measure/object-census/` (`run-oc.sh`, `oc.py`).
- With `QJS_CODE_CENSUS` (feature `ha-fit-code-census`), every object made by `JS_NewObjectFromShape` enters the string census's pointer table (kind 2) with an allocation number, the innermost frame and a site tag; `free_object` removes it.
- `JS_ObjectCensusDump` walks the GC object list and writes, as text:
  - per object: class, flags (prototype, fast array, …), reference count, shape, property-array block, the kinds of its property values, fast-array capacity, count and block, attached blocks (bound-function and C-function records, Map/Set state and records, Promise data, closures' var_refs arrays), the function it instantiates, a weak reference, creation frame and site, and **references to it**: from properties, array elements, closure variables, shapes (as a prototype), Map/Set records and bound functions;
  - per shape: block, hash size, slots allocated and used, deleted slots, hashed or not, reference count, prototype, first names;
  - the other GC objects (var refs with detached / holding an object, async frames).
- The host writes beside it (`<dump>.w`) each node wrapper's state: listeners or data, custom element, anchor, members.
- **The fork's tables live in the C library's own `malloc`**, outside the counting allocator. The census runs passed the same checks at the same caps (nodes 5 996 / 6 170, refused 0, problems 0). A first run without the host's wrapper dump peaked at 23.57 / 24.63 MB requested, as the uninstrumented NDEBUG baseline (ha-fit.md: 23.58 / 24.63); the run the tables come from adds the wrapper dump, which goes through the counting allocator, and peaked at 23.67 / 24.76.
- **Sizes are block sizes:** the arena class (8-byte steps to 128 B, then 16 and 32), or the request for larger blocks.
- **Limits:** the site tags are the string census's (JSON.parse, body read, host API); everything else is "other", and the frames are those of minified bundles (most objects come from anonymous functions on one long line). Node kind (element, text) is not recorded: the host's DOM is out of reach outside a binding.

**Runs:** composed `store,intl,idb,strips`, `--features ha-fit-native-intl,ha-fit-shadow-dom,ha-fit-record-atoms,ha-fit-code-census`, wasm32 (NDEBUG, as main) under Node 26 in a Linux container, the tapes of ha-fit.md, at the floors: `page_heap` 25.5 MB (125 entities) and 26.5 MB (500). Dumps at each 32 KB of new allocator peak above 22.5 / 23.5 MB (the last one is "the peak"), after the load, the push, at the end and at rest (after eviction and a GC). The J2 corpus: the bench (`bench,js-lazy-functions,js-code-census`), dumped at each page's end.

## Census

### By class, at the peak

MB; "object" is the 48-byte blocks, "attached" the blocks hanging off the object (records, var_refs arrays, Map/Set state).

| class | 125: count | 125: MB | 500: count | 500: MB | object | properties | array values | attached |
|---|---|---|---|---|---|---|---|---|
| closures | 34 314 | 2.50 | 35 104 | 2.55 | 1.57 | 0.64 | | 0.28 |
| plain objects | 23 730 | 2.10 | 26 750 | 2.38 | 1.09 | 1.02 | | |
| arrays | 10 380 | 0.88 | 11 365 | 0.96 | 0.48 | 0.12 | 0.29 | |
| Map / Set / WeakMap | 3 012 | 0.84 | 3 219 | 0.88 | 0.14 | 0.05 | | 0.66 |
| host-class objects (4 212 / 4 287 of them node wrappers) | 4 390 | 0.32 | 4 483 | 0.34 | 0.20 | 0.12 | | |
| Promise | 1 492 | 0.14 | 1 620 | 0.15 | 0.07 | 0.03 | | 0.05 |
| promise / async functions | 912 | 0.07 | 984 | 0.08 | | | | |
| native functions | 759 | 0.05 | 760 | 0.05 | | | | |
| bound functions | 255 | 0.03 | 279 | 0.03 | | | | |
| prototypes | 177 | 0.03 | 195 | 0.03 | | | | |
| other | ~380 | 0.03 | | | | | | |
| **all objects** | **79 975** | **7.0** | **85 350** | **7.5** | 3.66 | 2.03 | 0.29 | 1.01 |
| var refs (not objects) | 32 803 | 1.00 | 33 571 | 1.03 | | | | |
| shapes | 7 297 | 1.24 | 7 642 | 1.31 | | | | |

At rest the set is nearly the same: 79 500 / 85 000 objects, 3.64 / 3.89 MB of object blocks (0.3 % fewer than at the peak). Objects live with the app (components, closures, the data model), not as temporaries: a design that frees later has little to free.

### Where they come from

- JSON.parse made 3 860 / 5 010 objects, 0.31 / 0.38 MB (the data model, the translation tables); bodies read with functions 0.10 MB (template objects); the host's APIs a few hundred KB (wrappers from `nextNode`, `importNode`, `createComment`; `addEventListener`'s listener arrays 0.16 MB).
- The rest is the page's code: Lit components, their closures and arrays. The largest frames are top-level functions of HA's bundles.

### Properties

Named properties (array elements apart), at the peak, 125 entities:

| own properties | objects | property arrays MB | slack MB | slots allocated / used |
|---|---|---|---|---|
| 0 | 9 437 | 0.14 | 0.14 | 18 899 / 0 |
| 1 | 15 741 | 0.17 | 0.05 | 22 781 / 15 741 |
| 2 | 30 250 | 0.46 | 0.00 | 60 584 / 60 500 |
| 3 | 12 962 | 0.30 | 0 | 38 886 / 38 886 |
| 4 | 2 487 | 0.08 | 0 | |
| 5–8 | 6 261 | 0.37 | 0.05 | 48 576 / 41 605 |
| 9–16 | 2 182 | 0.21 | 0.02 | |
| 17–64 | 615 | 0.16 | 0.03 | |
| 65+ | 40 | 0.14 | 0.02 | 18 495 / 15 871 |

- **Slack 0.32 / 0.34 MB:** an object's property array has its shape's `prop_size` slots, which grows by half (2, 3, 4, 6, 9, 13, …) as the first object of the shape gains properties; the next objects of that shape take the same size. 0.25 MB of it is on shared shapes. Block rounding adds 0.01 MB.
- **0.14 / 0.15 MB is objects with no property at all** (9 400 / 9 800: empty literals, Map/Set and Promise objects, wrappers): each gets two slots (16 bytes).
- Sized to use, property arrays would be 1.71 MB instead of 2.03 (125) and 1.88 instead of 2.21 (500).
- Closures hold `length` and `name` (23 500 with 2 properties) and the lazy `prototype` (9 500 with 3): 0.64 MB of property arrays.

### Shapes

| objects using the shape | shapes | MB | hashed | mean properties | header | hash table | slots |
|---|---|---|---|---|---|---|---|
| one | 6 401 | 1.135 | 2 732 | 8.5 | 0.29 | 0.34 | 0.48 |
| 2–9 | 656 | 0.079 | all | 4.6 | | | |
| 10–99 | 177 | 0.018 | all | 3.4 | | | |
| 100+ | 60 | 0.006 | all | 2.9 | | | |

- **92 % of the shape bytes are shapes of one object:** dictionaries (3 650 plain objects with 9.9 properties on average: translation tables, entity maps, CSS variable maps; the five largest hold 4 635, 2 122 and about 1 500 keys, 0.17 MB together), arrays with named properties (1 350, template objects), wrappers that became custom elements (430, 15.5 properties), prototypes. Shared shapes are 0.10 MB.
- QuickJS has no dictionary mode: a one-object shape is a shape like any other, hashed while it can still be shared; 3 670 are unhashed (deletes or flag changes, then the object owns it). 114 have deleted slots.
- A shape costs 48 bytes of header, 4 bytes per hash bucket (at least the slot count, rounded to a power of 2) and 8 per slot. The hash tables are 0.34 MB; at a load of 1 instead of up to 0.5 they would be about half.

### Arrays

- 10 380 arrays at 125 entities, 9 030 fast; their values are 0.29 MB, 34 200 elements. **Capacity slack is 0.03 MB**: fast arrays grow to their length in practice. 846 fast arrays are empty; 1 350 arrays are not fast (0.04 MB of properties).

### Closures

- 34 300 function objects (1.57 MB of objects, 0.64 of properties); 26 300 capture variables, through var_refs arrays of 0.28 MB (55 700 slots) and **32 800 var refs, 1.00 MB at 32 bytes each**, nearly all detached (the frame returned); 23 400 hold an object.
- The most-instantiated functions are a few closures of the Lit and app runtime, made about 2 400 times each.

### Node wrappers

The host's wrappers (j2-design.md section 3) are JS objects of the host class with a 72-byte `NodeObj` cell beside them; the meter charges 186 bytes per wrapper for the cell, its map and member entries (the 0.70 MB of ha-fit.md is that charge, not measured bytes).

| own properties | listeners / data | custom element | wrappers (125, peak) |
|---|---|---|---|
| none | – | – | 3 292 |
| some | yes | – | 374 |
| some | yes | yes | 339 |
| none | yes | – | 198 |
| some | – | yes / – | 9 |

- **Wrappers are already made lazily:** 4 200 of 6 000 nodes have one; the rest were never touched by the page.
- 3 290 are unmodified (no own property, no listeners, not custom, no weak reference). **2 210 of those are referenced from JS** (Lit's parts and template instances hold the nodes they render into); **1 076 are held only by their tree's anchor**. Dropping those and making them again on demand would free at most 1 076 × (64 + 186) bytes, **0.27 MB**, later rather than at allocation.

### J2 corpus (at each page's end)

| page | objects | object MB | properties MB | shapes MB | var refs | 40-byte objects save |
|---|---|---|---|---|---|---|
| dashboard | 2 313 | 0.106 | 0.058 | 0.053 | 464 | 0.018 |
| Tasmota | 2 131 | 0.098 | 0.055 | 0.051 | 420 | 0.016 |
| ESPHome | 2 338 | 0.107 | 0.060 | 0.051 | 435 | 0.018 |
| htmx | 2 672 | 0.122 | 0.065 | 0.056 | 671 | 0.020 |

Mostly the stub's and built-ins' objects; the property slack is 0.007 MB per page.

## Designs, ranked

| # | design | peak saved, 125 / 500 | kind | cost | risk | generality |
|---|---|---|---|---|---|---|
| 1 | **Objects 40 bytes on 32-bit:** the union's value stored as two 32-bit words, read and written through `js_object_data()` | **0.61 / 0.65** | avoids | one field, 37 accesses through two accessors | low: i686 has used this layout all along; 64-bit unchanged | every object, every page |
| 2 | property arrays sized to use (capacity per object, from the block size), none for objects without properties | ≤ 0.32 / 0.34 (no-property part 0.14 / 0.15) | avoids most | every place that compares `prop_count` with `prop_size` | medium: the invariant "array has `prop_size` slots" is everywhere | every page with objects |
| 3 | var refs 24 bytes (no `pvalue` once detached) | 0.25 / 0.26 | avoids | the closure-variable access path | medium, speed | closures |
| 4 | unreferenced unmodified wrappers dropped at the sweep, made again on demand | ≤ 0.27 | frees later | host sweep plus a fork query (reference count, own properties) | medium: DOM identity | DOM-heavy pages |
| 5 | shape hash tables at load 1 | ≤ 0.17 | avoids | `resize_properties` | low, lookups longer | dictionaries |
| 6 | lazy `length`/`name` on closures | ≤ 0.36 (the 2-property arrays) | avoids | property enumeration and deletion semantics | high | closures |
| — | array capacity slack | 0.03 | | | | |

- **Why 1:** the bytes are padding, not data, so nothing about objects changes; the saving is an allocation avoided for every object, the kind that shows in full at the peak (runtime-strings.md). It is the only design over the 0.4 MB bar.
- **2 is the next one** if the owner wants 0.3 MB more, but not bundled with 1 to clear a bar. Its cheap part, no property array for objects without properties, is 0.14 MB.

## Design 1, built and measured

Fork `lhns/quickjs-ng` `ff4c6a1` and `lhns/rquickjs` `879354e`, branches `runtime-objects` (ADR 0009 amendment):
- With 32-bit NaN boxing, `JSObject.u.object_data` is two `uint32_t`, read and written through `js_object_data()` and `js_object_data_set()` (37 accesses). The union is 4-aligned and 12 bytes, so the object is 40 bytes. Plain C: the value is copied in and out with `memcpy`, never accessed as a 4-aligned `uint64_t`.
- 64-bit builds compile the same code as before (the field is a `JSValue`).
- A `static_assert` holds 40 bytes on 32-bit compact-arena builds; the P4's cross build compiles it.

**ha-fit** (composed `store,intl,idb,strips`, `--features ha-fit-native-intl,ha-fit-shadow-dom,ha-fit-record-atoms`, wasm32 with NDEBUG in Node 26 in a Linux container; before is main `ffa467b`; each build searched its own floor, then one run at the floor and one uncapped, every block replayed through ESP-IDF 5.5's TLSF). MB:

| | floor `page_heap` | TLSF peak | TLSF at rest | TLSF high-water | requested peak / at rest | JS heap |
|---|---|---|---|---|---|---|
| 125, before | 25.5 | 24.06 | 23.71 | 25.37 | 23.59 / 23.36 | 15.15 |
| 125, after | **25** | **23.44** (−0.62) | **23.08** (−0.63) | 24.86 | 22.96 / 22.74 | 14.53 |
| 500, before | 26.5 | 25.13 | 24.56 | 26.30 | 24.64 / 24.21 | 15.82 |
| 500, after | **26** | **24.45** (−0.68) | **23.91** (−0.65) | 25.52 | 23.96 / 23.55 | 15.17 |

Uncapped (`page_heap` 400, the same cap on both sides): TLSF peak 25.36 → 24.73 (−0.63) at 125 entities and 26.56 → 25.89 (−0.67) at 500; at rest −0.63 and −0.68.

- **The saving shows in full at the peak:** −0.62 / −0.68 MB of TLSF peak against the census's 0.61 / 0.65. The allocation is avoided, not freed later.
- Before reproduces ha-fit.md's NDEBUG baseline to the hundredth (24.06 / 25.13).
- **Checks:** nodes 5 996 / 6 170, refused 0, problems 0, the push and the dialog, in every run.

**J2 corpus** (the bench on wasm32, `bench,js-lazy-functions`, bytes):

| page | peak before → after | end before → after |
|---|---|---|
| dashboard | 282 251 → 272 761 (−9 490) | 269 865 → 269 865 |
| Tasmota | 369 189 → 352 797 (−16 392) | 366 293 → 317 117 (−49 176) |
| ESPHome | 289 019 → 272 627 (−16 392) | 268 787 → 268 787 |
| htmx | 797 559 → 781 167 (−16 392) | 709 391 → 709 391 |

No peak rises; the steps are arena pages (4 KB).

**Fork suites** (all on `ff4c6a1`):
- `tests.conf`: 0 errors; test262 fast subset: 52 known errors in 81 192 runs, as stock. Builds: stock; compact arenas with lazy bodies forced under ASan; stressed under ASan; stressed `-m32`; forced `-m32 -malign-double`.
- **`-m32 -malign-double`** makes `uint64_t` 8-aligned on i686, as on wasm32 and riscv32. It is the only x86 build that runs the new layout: on plain i686 objects were already 40 bytes, and 64-bit builds compile the old code.
- `object-size-test` **fails before the change on wasm32** (an object's block 48 bytes, wasi-sdk 24) and passes after (40); it also checks every class that keeps a value in the object (Date, Number, String, Boolean, Symbol, BigInt, Error). It passes under ASan and `-m32 -malign-double`, with `json-string-test`, `lazy-record-test` and `lazy-pin-test` (forced, record atoms).

**Speed and the device** (`cross-p4` in CI, `js-bench` on the P4 build in QEMU, where a printed ms is a million guest instructions; main's run at `d4ad0ed` against the PR):
- Every time is the same to the 0.1 ms: dashboard compile 1.8, run 0.9, events 62.2 → 62.1 ms; htmx compile 38.2, run 2.0, events 589.7 → 590.0 ms; cold compile 93.7 ms, bytecode load 5.5 ms, body reload 40.6 µs per body.
- The P4 build compiles the `static_assert`, so its objects are 40 bytes; its peaks fall as on wasm32: dashboard 283 464 → 273 985 B, htmx 856 616 → 840 224 B (ends unchanged).

## Design 2's first half, built and measured: no property array without properties

The owner chose the zero-property half of design 2 (2026-12-08). Fork `lhns/quickjs-ng` `4602c98` and `lhns/rquickjs` `c660791`, branches `empty-props` (ADR 0009 amendment):
- `JS_NewObjectFromShape` allocates the property array only when the shape has properties, and for arrays (it writes their `length` at once) and errors. Otherwise `prop` is NULL.
- **Errors keep their array:** the first CI run failed the host test `out_of_memory_that_the_gc_takes_back_is_an_ordinary_error` on Windows (4 runs in 5 locally).
  - An out-of-memory error object was made, and then its message's property array could not be allocated, so the page logged a bare `InternalError`.
  - Before, the array came with the object.
  - With errors allocating at creation again, the test passed 8 of 8 runs. The page has two errors at the peak, so the saving is unchanged.
- `add_property` allocates it with the first property, at the shape's `prop_size`, which is the size creation used to allocate. The capacity still comes from the shape (no per-object field), and the growth sequence (2, 3, 4, 6, 9, …) is unchanged.

**Checked before building:**
- **Which objects have no property** (census at the peak, 125 / 500 entities; 9 437 / 9 817 objects, 16 bytes each):
  - host-class objects, nearly all node wrappers: 3 667 / 3 644;
  - Map/Set: 2 931 / 3 126;
  - plain objects: 1 287 / 1 337;
  - Promises: 1 136 / 1 255;
  - closures: 246; host exotic objects: 160 / 197; a few typed arrays and Proxies.
- **Readers of `prop`:**
  - GC mark, free, `JS_ComputeMemoryUsage`, the bytecode writer and the property lookups only reach `prop[i]` for `i < prop_count`, which is 0 here.
  - Freeing NULL is a no-op. `JS_ComputeMemoryUsage` already checked for NULL.
  - Shape changes (`js_shape_prepare_update`, prototype changes) keep `prop_count` at 0.
  - `compact_properties` only runs on objects with deleted properties.
  - The lazy-body code and the bytecode reader do not touch `prop` directly; they add properties through `add_property`.
- **Writers of `prop[0]` right after creation:**
  - Arrays (`length`): they keep their array.
  - `arguments` and RegExp results: their shapes have properties.
  - The C function case wrote a slot past its properties; that write is removed.
- **Paths that make `prop` grow:**
  - `add_property` covers both branches: a hit on a hashed shape now reallocates whenever `prop` is NULL, and an in-place add allocates first.
  - `resize_properties` starts from NULL through `js_realloc`.
- **Allocation failure:** `add_property` returns NULL, as it already did when a resize failed, and every caller checks it. The one unchecked caller, an Array created from an empty shape, keeps its array. The object's shape is unchanged when the allocation fails.

**Unchecked property definitions:** several property definitions in the fork did not check for failure: `js_function_set_properties` and the `prototype` in `js_closure`, `JS_NewCFunction3`, `build_for_in_iterator`, `Proxy.revocable`, the `length` of a String wrapper, and the fields of an `AggregateError`. Out of memory there left an object without that property and no error. This was already so, but it became a little more likely once the first property allocates. Found by the independent review of #147. Fixed since (`oom-checked-props`, ADR 0009 amendment of 2026-12-08): every definition on a new object now checks its result, and a lazily made property (a function's `prototype`, a global such as `Math`) stays lazy when making it fails instead of becoming `undefined` for good. `oom-props-test.c` fails on the old code and passes after.

**ha-fit** (as in "Design 1": composed, NDEBUG, TLSF replay, a floor search per build; before is main `de1e383`). MB:

| | floor | TLSF peak | TLSF at rest | TLSF high-water | requested peak / at rest | properties (census) |
|---|---|---|---|---|---|---|
| 125, before | 25 | 23.44 | 23.08 | 24.85 | 22.96 / 22.74 | 2.02 |
| 125, after | **24.5** | **23.28** (−0.16) | **22.92** (−0.16) | 24.44 | 22.80 / 22.58 | 1.88 |
| 500, before | 26 | 24.45 | 23.91 | 25.49 | 23.96 / 23.55 | 2.19 |
| 500, after | **25.5** | **24.31** (−0.14) | **23.77** (−0.14) | 25.49 | 23.82 / 23.41 | 2.05 |

- Uncapped: TLSF peak 24.73 → 24.57 at 125 entities and 25.89 → 25.73 at 500 (−0.16 each).
- The census predicted 0.14 / 0.15 MB, and the measurement matches it: the allocation is avoided.
- Checks unchanged: nodes 5 996 / 6 170, refused 0, problems 0.

**J2 corpus** (bytes, before → after): dashboard peak 272 761 → 272 001, end 269 865 → 253 473; Tasmota peak 352 797 = 352 797, end 317 117 → 333 509 (+16 KB: one arena page); ESPHome peak 272 627 =, end 268 787 → 252 395; htmx 781 167 = / 709 391 =. No peak rises.

**Fork suites** (`c95e8ab`; for `4602c98`, the error class added: `tests.conf` and the unit tests under ASan):
- `tests.conf` 0 errors.
- test262 fast: 52 known errors, in stock, forced ASan, stressed ASan and stressed `-m32` builds.
- `empty-props-test` fails on the old code (x86-64: 120 bytes per empty object and 64 000 bytes of property arrays for 2 000 objects) and passes after (80 bytes, none). It also gives first properties to empty objects, Maps, Promises, Sets, an Array subclass, a frozen object, and an object after a delete and after a prototype change.
- `memory-usage-test`, `object-size-test`, `json-string-test`, `lazy-record-test` and `lazy-pin-test` pass under ASan and `-m32 -malign-double`.

**Speed and the device** (`cross-p4`, QEMU instruction counts, main `de1e383` against the PR's first run):
- Times are equal or lower: dashboard events 62.1 → 61.6 ms, htmx events 590.0 → 587.7 ms. Compile, run, cold compile, bytecode load and body reload are unchanged to 0.1 ms.
- P4 peaks: dashboard 273 985 → 273 881 B, htmx 840 224 B unchanged. Ends: dashboard 271 089 → 254 697 B, htmx 729 000 → 712 608 B.

## Decisions for the owner

1. **Merge design 1?** −0.62 / −0.68 MB at the TLSF peak, a floor step lower at both sizes, generic, no behaviour change. Recommended.
2. **Property arrays sized to use (design 2), at most 0.32 / 0.34 MB?** Its first half, no property array for objects without properties (0.14 / 0.15 MB), is built since (above). The other half, about 0.18 MB, needs a per-object capacity.
3. The other items (var refs 0.25 MB on a hot path, wrappers ≤ 0.27 MB freed later, shapes ≤ 0.17) are below the bar; recommended to drop unless the owner wants them.
4. `JS_ComputeMemoryUsage` leaves out var refs and Map/Set records (about 1.9 MB on this page), so ha-fit.md's census rows under-count the JS heap's objects. Correct the report (a measurement fix in the fork), or leave it and use this census when it matters?

## Rerun

- Census: this repo's branch `runtime-objects-census` (pins `lhns/rquickjs` `33abfcf`), `--features ha-fit-native-intl,ha-fit-shadow-dom,ha-fit-record-atoms,ha-fit-code-census`, wasm32 as ha-fit.md's Rerun.
- Run: `W=<data> R=<repo> tools/measure/object-census/run-oc.sh <wasm> <entities> <page_heap MB> <tag> <min peak bytes>`; it primes a store uncapped, then runs at the cap and writes `oc-peak|load|push|end|rest.txt` (and `.w`).
- Read: `python3 tools/measure/object-census/oc.py <dump>`.
- The bench writes `oc-<page>.txt` with `HA_FIT_DATA=<dir> HA_FIT_OC_DIR=/data/<sub>`.
