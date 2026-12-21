# 0018. Lazy function bodies from stored bytecode

Status: Proposed
Date: 2026-12-03

## Context
- **Owner decision (2026-12-03):** build lazy function preparation in QuickJS; slow loading of big sites is acceptable.
- **What it is for:** QuickJS-ng compiles a whole script or module into one tree of `JSFunctionBytecode`s (`js_create_function`) and keeps every body (code, variable definitions, constant pool, line table) in RAM whether it runs or not. Home Assistant's frontend loads 10.9 MiB of code eagerly at 32-bit, of which 12 801 functions never run (docs/js/home-assistant-real.md on `ha-real`).
- **Two ways to keep a body out of RAM until its first call:**
  - **Lazy compile** (V8's preparser): parse only to find function boundaries and compile a body on its first call. QuickJS resolves closures across the whole function tree while compiling, so a skipped body needs the scope analysis of a full parse, and its source must stay reachable (4.88 MiB for HA). Every body that runs is parsed twice. Compiling costs about 838 instructions per source byte against 45 to read bytecode (docs/js/quickjs-emulated.md, P4 counts). Not prototyped.
  - **Lazy load:** compile once, write bytecode in which every function record can be skipped, read it back keeping each nested function as a header only, and read its body from the blob on the first call. QuickJS's bytecode reader is already per function and reloading needs no parser state.
- **Measured** (docs/js/lazy-functions.md, 32-bit): HA's heap at rest after start-up, a push and a tap is 11.5–11.7 MB lower than today's host (eager, sources kept) and 5.9–6.1 MB lower than eager without sources, the blob in RAM included; HA start-up +7–8 % on the host (the extra write and read at compile). The J2 corpus changes little (htmx −120 KB peak). Flash: +5.8 KB on the P4 (`js-bench` image), +9.6 KB on the S3 `js` image.

## Decision
- **Lazy load from stored bytecode, in our QuickJS-ng fork** (`QJS_LAZY_FUNCTIONS`, ADR 0009 amendment of 2026-12-03), behind the `js-lazy-functions` cargo feature of `embedded-browser-js`.
- **One mechanism, three uses:** a function is a resident header plus a separately allocated body; no body means "read it from the store".
  - *Born lazy:* every script and module the runtime compiles (not direct eval) is written with sized function records and read back at once, so its nested functions start as headers (`JS_SetLazyCompile`). The top-level function is read whole.
  - *Loaded on first use:* a call, a generator or async start, `toString` (when the source is kept), or writing the function again.
  - *Evicted:* `JS_EvictFunctionBodies` drops bodies not called since the last pass, except functions a frame still pins: running ones, and suspended generators and async functions (they keep a pc into their code), see the amendment below. Constant pools stay, so template objects and nested functions keep their identity (Lit keys its template cache by the strings array).
- **The header** keeps what closures and reflection need before a call: flags, kind, name, argument counts, closure variables, file, line and column. On 32-bit that is about 100 B plus 8 B per closure variable.
- **The store** is the script's blob in RAM, charged to the JS meter for as long as any of its functions lives; the GC pacer counts it as outside QuickJS's own heap. A store on flash or SD is a later step (below).
- **Time:** a store's read time (only that, only when the read succeeds, at most the call's budget in total) moves the call's deadline and is left out of the page's load budget: it is I/O the script did not ask for. Parsing a body counts as script time, so a page cannot buy time by retrying loads.
- **Defaults:** records under 64 B are read at once; line tables are kept (stack traces keep positions); sources are not kept, so `Function.prototype.toString` of a page function returns QuickJS's `[native code]` stub, as stripped bytecode does (j2-design section 7). Kept sources are read again from the store on each `toString`.
- **Boards:** the P4's `js` feature turns it on; the S3 keeps it off (9.6 KB of its 140 KB left) and can opt in with `js-lazy-functions`.

## Consequences
- A function that never runs costs its header instead of its body, and a cold body can be dropped under memory pressure and read again later.
- The blob is a second copy of every body in RAM, compact, for the page's life (7.1–7.3 MB for HA); the measured saving already pays for it. Taking it off the heap saves that much more.
- First calls pay a read and a parse (about 45 instructions per byte of the function's record on the P4 estimate); a script is compiled and then written and read once more at load.
- `toString` of page functions loses its source by default.
- A fork of QuickJS-ng and of rquickjs to keep up to date: about 800 lines in `quickjs.c`, all under `#ifdef QJS_LAZY_FUNCTIONS`; off, the C is stock.
- **Later, not decided here:** a flash or SD store. `BlobStore` has no ranged read and may drop an entry at any time, so it needs a store pinned for the page's life with an integrity check on every read (the card can change between reads; QuickJS does not validate bytecode), and a miss must be survivable (recompile the script). With it, the j2-design section 7 cache could serve the same blob across loads.

## Amendment, 2026-12-03: the store on flash or SD
The later step above is built (`js-store`, docs/js/j2-design.md section 21): with a store that pins entries and `Config::store_secret`, the blob is written to the `BlobStore`, pinned for the page's life and read in checked ranges (a MAC per KiB), a load reads only the function's own body, and the same entry serves later loads instead of a compile. A failed read stops the page's scripts and drops the entry. Without a store or secret the blob stays in RAM as decided here.

## Amendment, 2026-12-04: pins decide eviction
- **Owner decision (2026-12-04):** one generic rule instead of exceptions: a function's body stays while anything pins it, and eviction gives back exactly the bodies with no pin.
- **Pins** (`js_function_pin`/`js_function_unpin` on the `JSFunctionBytecode`, a 16-bit count in the header's padding): every frame of the function holds one, running (`JS_CallInternal`) or suspended (a generator, async function or async generator, from `async_func_init` to `async_func_free`), and the writer holds one while it writes the function. A suspended frame also holds a reference to the bytecode, so its unpin reaches it when a cycle collection finalizes the function object first. The count saturates at 65 535 and then never falls: the body stays for good, never goes early.
- **Replaces** the stack walk that marked running functions and the rule that never evicted generators and async functions: async bodies with no frame left now go like any other (docs/js/code-to-store.md item 4a; measured in docs/js/lazy-functions.md).
- **For later steps:** whatever the function's record comes to own (cold header fields, the pool, nested headers, atoms) is dropped and rebuilt under the same rule: nothing pinned is touched.

## Amendment, 2026-12-08: evict when room is short
- **Owner decision (2026-12-08):** the periodic pass evicts cold bodies only when the JS heap is short of room, not whenever it holds over half its limit.
- **Rule:** at the host's periodic collection and before a collection the core asks for, `JS_EvictFunctionBodies` (bodies not called since the last pass) runs when the meter's room, its limit minus the JS heap, is under 4 MB, or under a quarter of the limit when that is less (small heaps, such as the S3's, still evict early). Out of memory still evicts every idle body first, as the last resort.
- **Why:** on Home Assistant the old rule evicted at every check up to `page_heap` 34 MB with 11 to 14 MB of room, and each tap read 485 to 608 bodies again (about 20 ms on the P4). 4 MB is the smallest margin that kept the page's floor (its tap's burst plus the scripts' slack). From about 2 MB above the floor the first push and tap read almost nothing again (153 / 338 tap reads at 26 MB against 638 / 854); a pass still evicts once or twice there, and none from 28 MB (125 entities) and above 28 (500). The cost is the peak: bodies stay until room runs short (docs/js/lazy-functions.md, "When bodies are evicted").
