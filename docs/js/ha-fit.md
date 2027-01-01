# Home Assistant fit: one yardstick, eight methods

Date: 2026-12-03. The owner's goal (ADR 0019) is Home Assistant's dashboard on the P4 through general browser features only. This doc builds one repeatable measurement for that, then prices each memory method on it, alone and composed. Nothing HA-specific went into the browser; the harness (tools/measure) knows HA only as a recorded tape and two probe scripts.

## Short answer

- **The yardstick exists and is repeatable.** HA's frontend is recorded once into a tape and replayed into the real host on wasm32 under the counting allocator: no container, no network, the engine's clock. The same cap twice gives the same bytes. A run takes about 25 s; a search for the smallest passing page budget takes 10 to 20 minutes with 4 runs at a time. `measure ha-fit` does it (feature `ha-fit`).
- **The replay is the live page:** 6 183 nodes after the tap at 125 entities, as PR #97 counted live; 6 377 at 500, against 6 383 live.
- **Today (lazy bodies only),** smallest passing totals, requested bytes, peak / at rest:
  - 125 entities: **55.8 / 55.4 MB** at `page_heap` 58 MB (PR #97 on i686: 54.7 / 53.3 at 57 MB);
  - 500 entities: **57.1 / 56.8 MB** at 59.5 MB.
- **All methods composed** (compiled code in the store, a built-in Intl, an IndexedDB in the store, a one-screen strip cache):
  - 125 entities: **28.2 / 27.8 MB** (28.5 / 28.1 with ESP-IDF's per-block cost) at `page_heap` 31.5 MB;
  - 500 entities: **29.4 / 29.0 MB** (29.7 / 29.3 with the per-block cost) at 33 MB.
- **Against the pass line:** neither is safe (24 MB). At 125 entities the page works without margin, 1.1 MB under 29.6 MB at its peak. At 500 it sits on the line: 0.1 MB over at the peak, 0.3 MB under at rest. The Intl row is a best case, and composed sits only 0.1 to 1.1 MB from the line.
- **What "500 entities" is:** the `demo:` install plus 375 `input_boolean`s in no area. They add states and registry entries and one tile card, not a larger dashboard. A real install with 500 entities placed in areas renders more cards and needs more.
- **Worth building, in order:**
  1. **Built-in Intl** (−19.3 MB at 125 and at 500): the one large lever. HA's Intl polyfills hold twice what PR #97 attributed to the time-zone table alone.
  2. **Compiled code on storage** (−7.6 MB at 125, −7.7 at 500): merged in PR #96; only the board's store and secret are left.
  3. **One-screen strip cache** (−1.2 MB): a board config value, free.
  4. **IndexedDB in the store** (−0.5 MB at 125, −0.6 at 500): too small to justify weeks of work for memory; build it only if apps need it.
- **Not worth building:**
  - **Allocator pools in `alloc.rs`:** QuickJS's small blocks never reach it. The fork already pools blocks up to 512 B in 4 KB arenas, and `alloc.rs` sees about 10 000 arenas. ESP-IDF's per-block cost on everything is 0.3 to 0.4 MB. PR #97's "10.9 MB allocator overhead" lives inside QuickJS's arenas (8-byte block headers that carry the GC fields, and partly used arenas).
  - **Plain data dropped and reloaded:** the bound is 0.2 to 0.6 MB (0.6 to 1.0 MB of QuickJS's own blocks), under the 3 MB kill number.
- **Code constants mapped from flash** has an upper bound of **4.2 MB**: function records 2.2 MB and atoms 1.9 MB at 500 entities, composed.
  - By the rule this is above the 3 MB kill number, so it qualifies.
  - My recommendation is to size the mappable part before building. A large share of the bound is GC-managed records and atoms that come from data, and keeping them in flash needs deep fork changes.
- **Measured since (compact arenas, PR #109; the numbers above are from before it):** [the code census](#code-census-measured) splits the 4.2 MB bound by category at the peak and at rest, and [the rows without a compiled-code store](#without-a-compiled-code-store-what-the-p4-has-today) are the firmware as it stands. Composed with the store, the floors fall to 30.5 MB (125 entities) and 31.5 MB (500), with 27.15 and 28.38 MB at the peak with ESP-IDF's per-block cost; without a store the same page needs 37 and 38 MB (33.6 and 34.9 MB at the peak).
- **Real Shadow DOM (`js-shadow-dom`, [rows](#real-shadow-dom-in-place-of-the-shim-js-shadow-dom))** in place of the shim takes 0.4 to 0.55 MB less at the peak (composed: 26.46 MB at 125 entities, 27.53 at 500) and draws HA's cards and dialog, which the shim does not. It needs 0.5 to 1 MB more `page_heap` (31 and 32.5 MB composed), because the facade charges its cascade data and sheets about 1.2 MB above the shim's. Below its floor the page goes blank rather than short.
- **The budget gap closed (docs/js/budget-gap.md):** script-made empty and whitespace text nodes (Lit's anchors) were charged an inline element's weight each, 4.5 MB on this page. Charged as whitespace since, the composed rows with real Shadow DOM need `page_heap` 27.5 MB (125 entities) and 28.5 MB (500), from 31 and 32.5, for the same bytes (26.45 and 27.53 MB at the peak); with the shim 27 and 28 MB, from 30.5 and 31.5.
- **Strings and a yardstick over-count (docs/js/runtime-strings.md):** the page holds 2.84 / 3.19 MB of strings at the peak (125 / 500 entities). The wasm32 `measure` build compiles QuickJS without `NDEBUG`, unlike the P4, so each string carries an 8-byte leak-list link the device does not have: the composed rows are 0.30 MB (125 entities) and 0.42 MB (500) above the device's figure, and rows with more strings are further above it. Fixed on 2026-12-07: the wasm32 builds now use `NDEBUG` ([before / after](#the-yardstick-built-like-the-device-ndebug-2026-12-07)).
- **A finding on the way:** the default user agent said Chrome 130. HA 2026.11 serves its modern build only to Chrome 132 or later; with Chrome 130 it served the ES5 build, which stops on the launch screen. The default is now Chrome 140 (`DEFAULT_USER_AGENT`), as in all runs here.


## The yardstick

**Workload.** HA's stock frontend (2026.11.3, `demo:` config) in the real host: the core, `QuickJsHost` with modules, web components and lazy bodies (the P4 `js` set plus web components), the large-sites preset (`HostOptions::large_sites`), wasm32 (4-byte pointers, `u64` aligned to 8 as on riscv32), under `tools/measure`'s counting allocator.

**Scenario** (as in [ha-stock-real-host.md](ha-stock-real-host.md), capped fit): load the Overview and run 150 s; a state push (`light.bed_light` toggled), 30 s; a tap (`action` on the first tile card, which opens the more-info dialog and imports its chunks), 10 s.

**Pass** (each run against an uncapped run of the same configuration):
- the probes after the load and after the push find the same elements, cards (`hui-*-card` counts) and states as the uncapped run;
- the push changed `light.bed_light`; after the tap the dialog exists and the page has the uncapped run's node count;
- no facade write refused (the core's `script write refused` log line), no out of memory, no `function body unavailable`;
- the same requests missing from the tape as the uncapped run (none, in practice);
- the page looks as it did when it was right: `hidden` and `boxes` (layout counts) and `layout` (the distinct `x:width` of the cards that have a box, left edge and width rounded: two columns, and their widths) equal the entry for the tape's entity count in `tools/measure/ha-fit/reference.txt`. A difference counts as a `problem`, so it fails the uncapped oracle too: comparing runs only with their own uncapped run cannot see a layout that is wrong in both (at 40561a9 `getComputedStyle` returned nothing, the sections view's two columns collapsed into one, hidden fell 2851 to 2069 and every run passed). The result line prints `hidden`, `boxes`, `layout` and `reference=ok|differs|skipped (no entry)`: a run that reports no `states` is a `differs` (a problem); a tape with no entry for its entity count and Shadow DOM configuration (the shim configuration has none) is skipped and checked against its uncapped run only. `hidden`, `boxes` and `layout` are also compared with the uncapped run's (identical at every passing cap). Fill an entry from a run whose screenshot (`HA_FIT_SHOT`) is right: with real `getComputedStyle` the Overview shows Areas and Summaries side by side (Summaries one column), as Chrome lays out the same dashboard; the older numbers (hidden 2851, boxes 694 at 125) came from the sections view's NaN fallback.

**Output.** The smallest passing `page_heap` (0.5 MB steps), and at that cap the measured total **at peak and at rest**: everything the process allocates after the harness's own setup (framebuffer, tape index, store folder), strip cache included. Requested bytes and the device allocator's overhead are reported apart (see [Pricing](#pricing-requested-bytes-and-allocator-overhead)). "At rest" is after the tap's 10 s, after the host evicts every idle body and collects (`memory_report`), with the dialog still open.

**Search.** `measure ha-fit` primes a store with one uncapped run (HTTP cache, the page's saved storage and, with `store`, its compiled scripts: a device that has shown the page before), runs the uncapped oracle from a copy of it, then a k-ary search between a failing and a passing cap (`--jobs` caps in parallel per round), then runs the answer again and one step above. Every run is a fresh process on a fresh copy of the primed store.

### Replay instead of a live instance

The corpus replayer could not take HA as it was (substring rows, string bodies, no way to push a recorded event), so the tape is new, in the same spirit:
- **Recording:** `EB_RECORD=<file>` makes the simulator's `SimNet` append every completed HTTP response (headers and body as received, still encoded) and every WebSocket message sent and received (`crates/embedded-browser-sim/src/record.rs`). One session per instance: log in from a seeded token, load, wait, the REST toggle from outside, the tap.
- **Replay:** `tools/measure/src/tape.rs` (`TapeNet`). HTTP by method and URL, bodies read from the tape per request (the replayer holds an index only). A WebSocket message the page sends is matched to a recorded one by its text without the id (else by its `type`); it gets the recorded replies with the ids rewritten to the page's. Coalesced frames are taken apart, so each reply follows its own message. A frame that came more than 1 s after its message, for a message that already had a frame, is a subscription event: it waits for the push step.
- **Clock:** the engine clock (`test-clock`), not wall time. Replies are instant; after up to 8 ticks at one time the clock jumps to the page's next timer, or one frame (16 ms) while the page is still busy. Script time budgets are off for the runs (they count wall time, and wasm is 20 to 40 times slower than the host); the yardstick measures memory.
- **Shims and probes** are put in front of the page by the harness (`tools/measure/ha-fit/*.js`), never by the browser.

**Validation against the live instance:** the replayed page has the live page's elements, cards, states and node counts (125: 1 523 elements against 1 526 live, 6 183 nodes after the tap, as PR #97 counted; 500: 1 580 against 1 583, 6 377 against 6 383). The three missing elements are `<style>`s; the live runs' loading screen (`hass-loading-screen`, shown when a panel loads slowly) never shows, since replies are instant. Uncapped at 125 the replay holds 46.5 MB of JS heap, against PR #97's 46.0 MB live (i686).

**Tapes and CI.** The tapes hold HA's frontend, so they are not committed: they were recorded once from a fresh `eb-ha-fit` container (HA 2026.11.3, the docs' image `sha256:24e541dd…be847`; 125 entities from `demo:`, 500 with 375 `input_boolean`s added), which was removed afterwards. No real install was contacted. CI builds and lints the `ha-fit` feature and runs the replayer's unit tests; a run needs the tapes (see [Rerun](#rerun)).

## Results

MB (MiB), wasm32. Each row is its own search: the smallest passing `page_heap`, then the run at that cap. "Requested" is what the code asked for; "device" adds ESP-IDF's per-block cost (next section). Peak is over the whole scenario; at rest is after the tap, every idle body evicted and a collection. Δ is the device peak against the baseline. The pass line is 24 MB (safe) and 29.6 MB (works, no margin).

### 125 entities (`demo:`)

| configuration | `page_heap` | peak, requested / device | at rest, requested / device | Δ peak | JS heap | strips |
|---|---|---|---|---|---|---|
| 1. lazy bodies off (`eager`) | 70 | 67.43 / 67.77 | 67.11 / 67.45 | +11.64 | 57.81 | 2.38 |
| **baseline: lazy bodies (today)** | **58** | **55.75 / 56.13** | **55.43 / 55.81** | — | 46.11 | 2.38 |
| 2. compiled code in the store (`store`) | 50.5 | 48.17 / 48.49 | 47.85 / 48.16 | −7.64 | 38.47 | 2.38 |
| 3. built-in Intl (`intl`) | 39 | 36.43 / 36.78 | 36.08 / 36.44 | −19.35 | 26.78 | 2.38 |
| 4. IndexedDB in the store (`idb`) | 57.5 | 55.20 / 55.59 | 54.83 / 55.21 | −0.54 | 45.48 | 2.38 |
| 6. one-screen strip cache (`strips`) | 58 | 54.55 / 54.93 | 54.23 / 54.61 | −1.20 | 46.11 | 1.19 |
| **2+3+4+6 composed** | **31.5** | **28.16 / 28.45** | **27.81 / 28.10** | **−27.68** | 19.62 | 1.19 |
| 2+3+4+6 composed, native Intl (`js-intl`) | 31.5 | 28.14 / 28.43 | 27.80 / 28.10 | −27.70 | 19.59 | 1.19 |

The single methods add up to −28.73 MB; composed they save −27.68. They overlap by about 1 MB: the store would have taken the Intl polyfills' compiled code off the heap too.

### 500 entities (`demo:` and 375 `input_boolean`s)

| configuration | `page_heap` | peak, requested / device | at rest, requested / device | Δ peak | JS heap | strips |
|---|---|---|---|---|---|---|
| **baseline: lazy bodies (today)** | **59.5** | **57.12 / 57.52** | **56.77 / 57.18** | — | 47.05 | 2.38 |
| 2. compiled code in the store (`store`) | 52 | 49.52 / 49.85 | 49.17 / 49.50 | −7.67 | 39.38 | 2.38 |
| 3. built-in Intl (`intl`) | 40.5 | 37.81 / 38.18 | 37.46 / 37.83 | −19.34 | 27.74 | 2.38 |
| 4. IndexedDB in the store (`idb`) | 59 | 56.50 / 56.91 | 56.08 / 56.48 | −0.61 | 46.33 | 2.38 |
| 6. one-screen strip cache (`strips`) | 59.5 | 55.92 / 56.32 | 55.57 / 55.98 | −1.20 | 47.05 | 1.19 |
| **2+3+4+6 composed** | **33** | **29.42 / 29.73** | **29.02 / 29.33** | **−27.79** | 20.42 | 1.19 |
| 2+3+4+6 composed, native Intl (`js-intl`) | 33 | 29.41 / 29.73 | 29.01 / 29.32 | −27.80 | 20.40 | 1.19 |

375 more entities cost 1.4 MB today and 1.3 MB composed (states, registry entries, one more tile card), about 3.5 KB per entity.

### Census bounds (7 and 8), composed, at rest

| bound | 125 entities | 500 entities | kill number | verdict |
|---|---|---|---|---|
| 7. code constants mapped from flash: QuickJS function records + atoms (upper bound) | 2.22 + 1.91 = **4.13 MB** | 2.23 + 1.94 = **4.17 MB** | 3 MB | over only as an upper bound: size the mappable part first |
| 8. plain data dropped and reloaded: JS heap freed by dropping the data model in place | **0.23 MB** (QuickJS blocks 0.56; JSON 0.23 MB) | **0.62 MB** (QuickJS blocks 1.02; JSON 0.41 MB) | 3 MB | under: do not build |

**The cap holds the page where #97 found it.** At each floor the pacer and the evictions ran as in PR #97: 8 collections (PR #97: 8), 12 eviction passes (14), no refused block (0). Just below each floor the dashboard comes up short (fewer elements, or fewer nodes after the tap). The page side sets the floor, as in PR #97. At 57.5 MB at 125 entities the facade refused one write (`script write refused, page heap exhausted`), the dialog's `importNode` failed, and the page ended with 5 261 nodes instead of 6 183; the JS meter refused no block.

**Against PR #97 (i686, live):** the baseline floor is 58 MB against 57, the peak 55.75 MB against 54.74, at rest 55.43 against 53.33. JS heap at the floor 46.1 against 44.5, the page 6.9 against 6.5. wasm32 aligns `u64` to 8 like riscv32 (i686 packs it to 4), and "at rest" here keeps the dialog open; both make the replay the larger and the closer to the device.

**Runs near a floor can be slow:** just under it, a page can spend minutes collecting (wasm), then fail its checks. Scripts still have a two-minute budget, and the search kills a run after 15 minutes as a fail; no run reached that here.

**Repeatability:** the composed configuration at 31.5 MB, run twice and again with the committed tool, gave identical bytes, collections, evictions and body reads; the search's own run of the same cap differed by 0.01 MB at the peak (`Date.now` is still wall time). The searches before the 500-entity `store` and `idb` rows ran with the script budgets off; the committed tool keeps two minutes per script, which no passing run comes near.


### Composed with the native Intl (PR #108)

The two `native Intl` rows replace the `intl` shim with the engine's own English `Intl` (`js-intl`, ADR 0021): built with `measure --features ha-fit-native-intl`, `--methods store,intl,idb,strips` (the `intl` shim is skipped, the other three are as in the rows above). Same primed store, same search, wasm32, Node 26 in a Linux container.
- **Same floors, same bytes.** 31.5 MB at 125 entities and 33 MB at 500, within 0.02 MB of the shim at the peak and at rest (JS heap 19.59 against 19.62 MB, and 20.40 against 20.42). The shim's best-case caveat did not bite: the native formatter objects take no more heap than the English, UTC-only shim's.
- **HA skips its polyfills.** A cold run requests 141 of the tape's 157 URLs (one of them the `idb` shim). The 17 it does not request are 11 `frontend_latest` chunks and all 6 `static/locale-data` files (the polyfills and their data; the shim run's count was 10 chunks, the extra chunk here was not identified). The page loads 123 modules and `Intl.DateTimeFormat` is `[native code]`.
- **Pass checks hold:** probes, cards, states and nodes equal the uncapped run's (6 196 nodes and 1 524 elements at 125, 6 378 and 1 581 at 500), the push and the dialog work, refused 0, problems 0, no request missing from the tape.
- **The pass line is unchanged:** 125 entities sits 1.1 MB under 29.6 MB at its peak; 500 sits 0.1 MB over at the peak and 0.3 MB under at rest. The native Intl costs +357 KB of P4 flash (PR #108), not heap.

### Code census (measured)

`measure ha-fit-run` and `measure ha-fit` print QuickJS's compiled-code memory by category (docs/js/flash-code.md, chunk 0), built with `--features ha-fit-native-intl,ha-fit-code-census`. Off by default and not compiled in: the fork's `JS_ComputeCodeCensus` (`QJS_CODE_CENSUS`, ADR 0009 amendment) and `QuickJsHost::code_census`.
- **What it counts:**
  - function headers (`JSFunctionBytecode`), closure variables, constant-pool slots, and the non-atom strings in constant pools;
  - the resident bodies' bytecode, line tables and `vardefs`, with a **high-water counter** of resident body bytes kept by the fork at every read, eviction and free (exact, not sampled);
  - atoms split into those code refers to (a function's name and file, its variables and closure variables, the atom operands of resident bytecode, and the atom table of every lazy blob, which holds a reference to each atom its bodies use) and all the others, each as headers and characters, plus the array and hash table.
- **At the peak** means a sample taken whenever the allocator's peak had grown by 32 KB since the last sample (after each batch of ticks). The last sample is the census at the peak, to a tick: 26.84 MB against the run's 26.86 (125 entities), 28.07 against 28.08 (500). The resident body bytes are also read **at the instant** the allocator sets its peak (the counter's address is watched in the allocator): 614 384 B (0.59 MB) at 125 entities and 649 318 B (0.62 MB) at 500, the table's values. **At rest** is after the host evicts every idle body and collects, as in the other rows.
- **Rows:** the composed configuration with native Intl (`store,intl,idb,strips`), searched again after compact arenas (PR #109): `page_heap` 30.5 MB at 125 entities and 31.5 MB at 500 (31.5 and 33 before #109). Peak / at rest, requested bytes: 26.86 / 26.53 MB at 125 (device, with the per-block cost: 27.15 / 26.81) and 28.08 / 27.68 at 500 (28.38 / 27.98).

| category (MB) | count, 125 / 500 | 125 peak | 125 rest | 500 peak | 500 rest |
|---|---|---|---|---|---|
| function headers, 104 B | 18 692 / 18 818 | 1.85 | 1.85 | 1.87 | 1.87 |
| closure variables, 8 B | 23 286 / 23 457 | 0.18 | 0.18 | 0.18 | 0.18 |
| constant-pool slots, 8 B | 20 320 / 20 496 | 0.16 | 0.16 | 0.16 | 0.16 |
| constant strings in pools (not atoms; mostly the cooked and raw strings of tagged templates), header and characters | 3 466 / 3 649 | 0.76 | 0.76 | 0.77 | 0.77 |
| template objects (the two arrays of each; their strings are in the row above) | 601 / 618 | 0.09 | 0.09 | 0.10 | 0.10 |
| `vardefs` of resident bodies, 20 B | | 0.18 | 0.15 | 0.20 | 0.15 |
| resident bytecode | | 0.35 | 0.28 | 0.37 | 0.29 |
| resident line tables | | 0.07 | 0.05 | 0.07 | 0.06 |
| *resident bodies in all (code, lines, `vardefs`)* | 1 372 / 1 593 at the peak, 734 / 747 at rest | *0.59* | *0.47* | *0.62* | *0.48* |
| atoms referenced by code: headers, 20 B | 24 934 / 25 036 | 0.67 | 0.67 | 0.67 | 0.67 |
| atoms referenced by code: characters | | 0.50 | 0.50 | 0.50 | 0.50 |
| all other atoms: headers | 7 864 / 8 627 | 0.21 | 0.21 | 0.23 | 0.22 |
| all other atoms: characters | | 0.38 | 0.38 | 0.39 | 0.39 |
| atom array and hash table | | 0.28 | 0.28 | 0.28 | 0.28 |
| predefined atoms | 242 | 0.01 | 0.01 | 0.01 | 0.01 |
| lazy blobs' atom tables (counted in the RAM above) | 55 966 / 56 230 entries, 251 blobs | 0.21 | 0.21 | 0.21 | 0.21 |

High-water of resident body bytes over the run (the fork's counter of code, lines and `vardefs`): 1.76 MB at both sizes, against 0.59 and 0.62 MB at the instant of the heap's peak. Bodies are resident in larger numbers at other times in the run, when the heap is lower; a design's saving cannot exceed what is resident at the peak.
- **Against the derived census (flash-code.md, before this):**
  - headers 1.85 MB at rest against 1.87 derived (the count is 18 692, not 18 900);
  - resident bytecode 0.28 and line tables 0.05, as derived;
  - atoms referenced by code are 1.17 MB with their headers (0.50 of it characters): 75 % of the atoms by count and 66 % of their bytes (the table apart); the others are 0.59 MB;
  - **constant strings in constant pools are 0.76 and 0.77 MB** (3 466 and 3 649 strings, headers and characters; 0.70 MB of it characters), inside the 0.3 to 0.5 MB estimate's order but above it. Most are the cooked and raw strings of 601 and 618 tagged-template objects (Lit's `html` and `css`); QuickJS freezes those arrays, so their elements are properties and a census that reads only the pool's string slots misses them. Plain string literals are atoms and are in the atom rows.
- **At the cap the peak holds few bodies.** The page's pacer and eviction passes keep 1 372 of 18 692 bodies (0.59 MB) in RAM at the peak, 734 at rest. An uncapped run (no pressure, cold store, 125 entities) keeps 11 258 bodies resident at the end of the scenario: 1.80 MB of bodies, 0.97 MB of it bytecode. A mapped design gets its share where the cap forces eviction, so the peak share in the table is the one to use.
- **Cost of measuring:** a census sample allocates about 5 KB (a bitmap with a bit per atom) while it runs, and the run's peak can include it. The rows were searched with the census compiled in. The final tables are single runs at those floors (30.5 and 31.5 MB) from a store primed by the same build: they pass the checks and give 26.86 / 26.53 MB (125) and 28.08 / 27.68 (500) at the peak and at rest.

### Without a compiled-code store (what the P4 has today)

The P4 firmware mounted no compiled-code store when this was measured (it now mounts one, ADR 0024: the SD card, else the flash partition; the flash-only rows are in the next section): its lazy blobs stay in the JS heap (6.4 MB here, against 0.11 MB with a store: method 2). `idb` also needs a store (its saving assumes values go to storage), so the honest row has neither. Same tapes, same search, native Intl (`--methods intl,idb,strips` and `--methods intl,strips`), compact arenas. MB, wasm32; peak / at rest, requested / device (with ESP-IDF's per-block cost, TLSF).

| configuration | entities | `page_heap` | peak, requested / device | at rest, requested / device | JS heap |
|---|---|---|---|---|---|
| store, native Intl, `idb`, `strips` (composed, as above) | 125 | 30.5 | 26.86 / 27.15 | 26.53 / 26.81 | 18.32 |
| no store: `intl,idb,strips` | 125 | 37 | 33.27 / 33.61 | 32.93 / 33.27 | 24.77 |
| **no store: `intl,strips`** | 125 | **37.5** | **33.90 / 34.25** | **33.57 / 33.91** | 25.43 |
| store, native Intl, `idb`, `strips` (composed, as above) | 500 | 31.5 | 28.08 / 28.38 | 27.68 / 27.98 | 19.05 |
| no store: `intl,idb,strips` | 500 | 38 | 34.57 / 34.93 | 34.17 / 34.53 | 25.60 |
| **no store: `intl,strips`** | 500 | **39** | **35.20 / 35.57** | **34.85 / 35.21** | 26.32 |

- **Without a store the page needs 6.4 to 6.5 MB more at the peak** (33.27 against 26.86 at 125, 34.57 against 28.08 at 500, both with `idb`; 7.0 and 7.1 MB for `intl,strips`, which also lacks the `idb` saving). That is the lazy blobs, 6.4 MB in RAM (0.11 MB of MAC tables and read window stay with a store).
- **`idb` is worth 0.6 MB** (33.90 against 33.27 at 125, 35.20 against 34.57 at 500). The shim drops what a page writes, as a store would; with no store, the values would stay on the heap, so `intl,strips` is the row for the firmware as it is and `intl,idb,strips` the best case.
- **Against the pass lines** (peak, requested bytes, `intl,strips`): 4.3 MB over 29.6 MB at 125 entities and 5.6 MB at 500, and 9.9 and 11.2 MB over the 24 MB safe line (10.25 and 11.57 with the per-block cost).
- **The floors moved with PR #109** (compact arenas): the composed row's floor is 30.5 and 31.5 MB, from 31.5 and 33, and its peak 26.86 and 28.08 MB, from 28.14 and 29.41. The no-store rows have no earlier measurement here; the older "today" baseline (58 and 59.5 MB) had the polyfills in.
- **The code census of the `intl,idb,strips` rows is the stored row's, to a byte** (18 692 headers, 24 934 code atoms, 1 372 bodies at the peak): where the blobs live does not change the functions or the eviction passes. Without `idb` the page has 18 662 functions and 34 430 atoms at 125 entities.

### With the store on flash only (no SD card; ADR 0024)

The store is one layer over the SD card and the `storage` flash partition. Without a card the partition is all there is: 3.94 MiB, about 3.8 MiB of FAT, a cap of 7/8 of it, **3.3 MiB** by the arithmetic; the QEMU job measured `eb: store: flash cap 3551744 bytes` (3.39 MiB), so the rows below, run at 3.3 MiB, are about 3% conservative. These rows ran on a `FolderStore` directly under the layer: they do not include the flash tier's thread, which copies each value once more while a put or get is in flight (at most 3.3 MiB). `measure ha-fit --store-cap-mb 3.3`, same tapes, search and native-Intl composed methods (`store,intl,idb,strips`), compact arenas; the store is the same `TieredStore` over a `FolderStore` of that cap, with the classes (cache, then code, then page data). MB, wasm32; peak / at rest, requested / device.

| Store | Entities | Floor `page_heap` | Peak (requested / device) | At rest (requested / device) |
|---|---|---|---|---|
| none: `intl,strips` | 125 | 37.5 | 33.90 / 34.25 | 33.57 / 33.91 |
| **flash only, 3.3 MiB** | 125 | **33.5** | **29.92 / 30.24** | **29.58 / 29.90** |
| SD or any store big enough | 125 | 30.5 | 26.86 / 27.15 | 26.53 / 26.81 |
| none: `intl,strips` | 500 | 39 | 35.20 / 35.57 | 34.85 / 35.21 |
| **flash only, 3.3 MiB** | 500 | **35** | **31.24 / 31.58** | **30.80 / 31.14** |
| SD or any store big enough | 500 | 31.5 | 28.08 / 28.38 | 27.68 / 27.98 |

- **Flash only recovers about 4 MB of the 6.4 to 7 MB the store is worth** (peak 29.92 against 33.90 at 125; 31.24 against 35.20 at 500) and sits 3 MB above a store that holds everything.
- **Verdict against the pass lines (24 MB safe, 29.6 MB works, no margin): flash-only Home Assistant misses both.** Its device peaks are 30.24 MB at 125 entities (0.6 MB over the no-margin line) and 31.58 MB at 500 (2.0 MB over); with a store that holds everything they are 27.15 and 28.38, under the no-margin line and over the safe one. A card is what makes Home Assistant fit; flash alone does not. Checks hold at both: nodes 6 196 and 6 378, refused 0, problems 0.
- **What stays resident:** the code the store holds is 3.46 MB of the 6.73 MB of compiled code at 125 entities (6.78 MB at 500): **51 % of the bytes (39 of 122 entries)**. The rest of the blobs stay in the JS heap (3.18 MB of blobs at rest at 125). A card holds all of it.
- **Page data survives the flood:** after a cold load that writes 6.7 MB of code into 3.3 MiB, the `localStorage` entry (the HA token) is still there and the run passes its checks. Code and cache entries cannot evict a page-data entry (`Data` class); `page_data_survives_a_flood_of_code_and_cache` is the unit test.
- **Writes (flash wear), bytes put into the store per page load** (125 entities; at 500 the ordered rows are 5.98 MB cold and 39 KB on a reload, uncapped 12.35 MB and 15 KB; the one-class variant was run at 125 only):

| Store | Cold load (empty store) | Reload (warm store) |
|---|---|---|
| uncapped (a card) | 12.15 MB | 15 KB |
| flash only, classes cache < code < data | 5.98 MB | **37 KB** |
| flash only, cache and code one class (LRU only) | 5.98 MB | 4.54 MB |

  **The ordering earns its place:** with cache and code one class, a reload's HTTP-cache entries evict compiled code that is then compiled and written again, 4.5 MB written per reload instead of 37 KB (a 120-fold cut). Kept. On flash a cold load writes 6 MB once; a reload writes nothing worth counting (a refused put, a store full of pinned code, costs no wear). Flash writes are FAT and wear-levelling traffic on top of these figures.
- The store the flash-only run ends with holds the code and the token and no HTTP-cache entry (the lowest class went first): the next load fetches its resources again, which the tape replays for free and a panel pays in network time.
- **Store index RAM:** one 16-byte bucket per file a tier holds (hash, use, size and class; built when the store opens), and one per key the layer has located (at most 512), with hash tables at most half empty: 1024 files on SD and 512 in flash at most, so 70 KB in the worst case (computed from the bucket sizes, not measured on a device) and the same at a 256 MB card as at the flash cap. An eviction pass takes about 100 bytes a file while it runs.

### Real Shadow DOM in place of the shim (`js-shadow-dom`)

Every row above ran with the host's light-DOM shim (`js-web-components`). These rows run the engine's Shadow DOM (ADR 0020, docs/js/shadow-dom.md, PR #101), which the P4 is about to turn on. Build with `--features ha-fit-native-intl,ha-fit-shadow-dom`. Same tapes, search and methods (native Intl). The shim rows were searched again from the same commit: they give the floors and bytes above to 0.01 MB, so the probe change below did not move them. MB, wasm32; peak / at rest, requested / device (TLSF).

| configuration | entities | `page_heap` shim → engine | peak, shim | peak, engine | at rest, shim | at rest, engine | JS heap shim / engine |
|---|---|---|---|---|---|---|---|
| store, native Intl, `idb`, `strips` | 125 | 30.5 → **31** | 26.87 / 27.16 | **26.46 / 26.75** | 26.53 / 26.82 | **26.24 / 26.52** | 18.32 / 18.01 |
| store, native Intl, `idb`, `strips` | 500 | 31.5 → **32.5** | 28.08 / 28.39 | **27.53 / 27.83** | 27.68 / 27.98 | **27.16 / 27.46** | 19.05 / 18.74 |
| no store: `intl,strips` | 125 | 37.5 → **38.5** | 33.91 / 34.25 | **33.52 / 33.86** | 33.57 / 33.91 | **33.29 / 33.63** | 25.43 / 25.14 |
| no store: `intl,strips` | 500 | 39 → **39.5** | 35.21 / 35.57 | **34.66 / 35.01** | 34.85 / 35.21 | **34.33 / 34.69** | 26.32 / 26.01 |

The shim run at the engine's floors (31, 32.5, 38.5 and 39.5 MB) gives its own floor's bytes to 0.01 MB, so the columns compare at the same cap too. Shim probes count 303 root containers at 125 entities (352 at 500), the engine's walk 303 roots (352).

- **Real Shadow DOM takes less memory, not more:** 0.4 to 0.55 MB less at the peak and 0.3 to 0.5 MB less at rest, of which about 0.3 MB is JS heap (no rewritten CSS text, no container wrappers). Uncapped the same holds (composed: 27.00 against 27.39 MB at the peak at 125 entities, 28.30 against 28.84 at 500). Against the pass line, the composed row at 125 entities is 3.1 MB under 29.6 MB at its peak (device bytes 2.85), and at 500 entities 2.1 MB under.
- **But it needs a larger `page_heap`:** +0.5 MB (composed, 125; no store, 500) to +1.0 MB (composed, 500; no store, 125). The floor follows the facade's charges, not the bytes. At the floor the script charge is 6.88 MB against the shim's 5.65 (125 entities) and 6.93 against 5.68 (500): +1.2 MB charged for 0.4 MB less memory. The engine's shadow charges at 125 entities are constructed sheets 0.85 MB (76 sheets, `RULE_COST` per selector), cascade data 0.55 MB (50 distinct lists, 1 028 selectors: 430 B a selector and 2 KB a list) and shadow state 0.45 MB (`page_counts().shadow`: 303 roots at about 1.2 KB, plus the boxes of hosts, slots and slotted nodes).
- **The P4 change:** with `js-shadow-dom`, raise `page_heap` by 1 MB for this app (or refit the cascade charge, below), and expect 0.4 to 0.55 MB less heap in use. The 78.8 MB in shadow-dom.md was the simulator's process heap on x86-64, uncapped, with HA's Intl polyfills and no compiled-code store: not comparable to these rows.
- **Pass checks:** probes, cards, states and nodes equal the engine's uncapped run (5 996 nodes and 1 190 elements at 125 entities, 6 170 and 1 237 at 500; the no-store rows 5 995 / 1 189 and 6 169 / 1 236), the push and the dialog work, refused 0, problems 0, no request missing from the tape.

#### Same page, same final state

The probes now walk into open shadow roots (`ha-fit/state.js`, `tap.js`); without that, `querySelectorAll` from the document finds 31 elements and no card with real Shadow DOM. With the shim the walk is unchanged (its container root is a light child of its host).

- **The same DOM.** After the load, a tag histogram over the shadow-including tree (an `HA_FIT_PROBE` script) is equal tag for tag except two: the shim's 258 root containers and its 76 scoped `<style>` copies in the head. After the tap: shim 1 899 elements = engine 1 496 + 303 containers + 100 scoped styles, with no residue. Cards, states, `light.bed_light` off then on, the dialog, the tapped element (a `div` of the `weather.demo_weather_north` tile) and every log line (stubs, `Worker`, 1 211 refused timers) are the same in both builds.
- **The engine draws HA; the shim does not.** Screens of the uncapped composed run at 125 entities after the push (`HA_FIT_SHOT=<prefix>` writes them): with the engine the sidebar, the header, the banner and the Summaries and Areas cards with their text ([engine](ha-fit-shadow-dom-engine.png)), and after the tap the weather more-info dialog ([tap](ha-fit-shadow-dom-engine-tap.png), at the left edge as shadow-dom.md notes). With the shim, the banner and the sidebar's labels without their layout, the header's actions stacked over the title, no cards and no dialog ([shim](ha-fit-shadow-dom-shim.png)). The shim leaves slotted content in place, so HA's layout components (drawer, toolbar, cards) lay out wrong. The layout counts show it: the engine lays out 694 boxes and 106 lines of text, the shim 742 boxes and 139 lines in a broken arrangement.
- **Below the floor the page goes blank, silently.** With the shim, a cap 0.5 MB under the floor trims the page's tail (5 486 nodes instead of 6 196 at 30 MB, 125 entities). With the engine, the dialog's import at the tap pushes the page over its budget and the core's cut drops the body's last block whole: `home-assistant` is one host holding the whole app, so the page falls from 4 439 nodes to 38 within a tick. At 38 MB (no store, 125 entities) no log line says so (refused 0, problems 0); at 30.5 MB (composed) a facade write was refused too. Any app with one root component behaves this way: shadow-dom.md's rule "a host in the body is cut whole (never inside its shadow tree)". Fixed since: the cut descends into the host's shadow tree and trims its tail (shadow-dom.md), and every cut logs a line ("page cut to fit the heap").

#### Where the engine's memory goes

The candidates, measured in an uncapped composed run at 125 entities (native x86-64 under heaptrack, at the peak, by allocation stack; the engine build against the shim build), and on the synthetic page below. Byte figures are x86-64; wasm32 holds less (4-byte pointers).

| cause | HA, engine only | measured | charged (wasm32 ledger) | note |
|---|---|---|---|---|
| 1. cascade data per distinct sheet list | 50 lists, 1 028 selectors | 0.22 MB (`CascadeData` rebuild, `add_styles`, selector maps): about 215 B a selector with the lists | 0.55 MB | the largest engine-only cost and the most overcharged; shared sheets are indexed again in every list (synthetic page: 0.77 MB for 41 lists, 2 862 selectors, 0.54 MB of it the class hash maps) |
| 2. per-root and per-node shadow state | 303 roots, 331 slots | 0.24 MB in `attach_shadow` (the out-of-line `ShadowData` and `ShadowRootData` with its `AuthorStyles`) | 0.45 MB | `ROOT_WEIGHT` has 1 KB of estimated cascade data per root on top of the per-list charge; removing it moved no floor at 125 entities and one step at 500, and would undercharge the synthetic page, so it stays |
| 3. slot bookkeeping and flushes | 331 slots | 0.10 MB (`flush_shadow_state`, `flush_shadow_styles`) | in 2 | |
| 4. DOM node overhead | 5 996 nodes | +8 B a node: 0.05 MB | in the slab | `Node` is 200 B with the feature, 192 without |
| 5. duplicated sheets | 76 constructed sheets, 8 `<style>`s | none found: sheets are parsed once (sheet parsing is 0.18 MB less than the shim's, which parses a scoped copy per tag) | 0.85 MB | `<style>` interning and shared constructed sheets work |
| 6. the `:host-context()` registry | 0 arguments | 0 | 0 | HA's first screen uses none |

What the shim spends instead, gone with the engine: the scoped copies of every adopted sheet (parse and rule data), the container elements and their wrappers, and the JS side of the rewrite (`host::shadow::acquire`, `adopt`, CSS text): about 0.9 MB at x86-64, against the engine's 0.56 MB above. Net the engine is 0.38 MB smaller there (37.35 against 37.73 MB at the peak), as in the wasm32 rows.

**Proposed fixes** (none built here):
1. **Refit the cascade charge on wasm32** (`CASCADE_SELECTOR` 430 B, `CASCADE_LIST` 2 KB, fit on x86-64 in PR #101): measured 215 to 270 B a selector at x86-64 here, less at wasm32. Charge saved on HA: about 0.3 MB of the 0.55; the floor gain is 0 to 0.5 MB (a cut of 0.31 to 0.36 MB of charge moved the floor by 0 at 125 entities and one step at 500, in the `ROOT_WEIGHT` trial). It needs a wasm32 measurement of the cascade bytes (`shadow-heap` on wasm with `shadow-sheets.html` against a variant sharing one list) before the constant changes.
2. **Shrink each list's selector maps after a rebuild** (Stylo fork: shrink the class, id and local-name hash maps of a `CascadeData` to fit once built): the maps are 70 % of the synthetic page's cascade bytes. Estimate 0.05 to 0.1 MB on HA, more on pages with many lists. A small fork change in `CascadeData::rebuild`, to measure first.
3. **One cascade per shared sheet, not per list** (Stylo: match a root against several `CascadeData`s, one per sheet, instead of one built per list): removes the re-indexing of shared sheets (synthetic page: most of its 0.77 MB). Deep fork work for 0.1 to 0.2 MB on HA; only worth it for pages with many distinct lists of large shared sheets.
4. **Cut inside a host's shadow tree** (core and fork: let `find_cut` go into the shadow tree of the last host, as it does for the body's own root): not memory, but it turns the blank page below the floor into a trimmed one, as with the shim.

#### A synthetic page: `testpages/shadow-sheets.html`

A component library's shape without HA content, tracked with `measure shadow-heap` (x86-64 host build, settled and collected, allocator live bytes without the strip cache): 40 component kinds, 4 instances each; every kind adopts two shared sheets (40 and 20 rules, `:host-context()` included) and its own 10-rule sheet, every fifth kind renders a `<style>` too, each host has a named and a default slot with two slotted children, and each root holds a nested `x-leaf` (`[base, leaf]`). 320 roots, 41 distinct lists, 2 862 cascade selectors.

| page | build | DOM nodes | allocator live | JS heap | rest (engine and DOM) |
|---|---|---|---|---|---|
| `shadow-components.html` (one sheet per kind) | shim | 3 118 | 6.81 MB | 0.81 MB | 6.00 MB |
| | engine | 3 018 | 6.87 MB | 0.68 MB | 6.19 MB |
| `shadow-sheets.html` (shared and own sheets, slots) | shim | 2 726 | 8.93 MB | 1.18 MB | 7.75 MB |
| | engine | 2 482 | 6.43 MB | 0.73 MB | 5.70 MB |

The engine is 2.5 MB smaller on the shared-sheet page: the shim parses a scoped copy of both shared sheets for each of the 41 tags. Its own largest cost there is the cascade data, 0.77 MB live against 1.31 MB charged (`styles_charge`). `measure shadow-heap` with `--features js-shadow-dom` now prints the `ShadowCounts`.

## Pricing: requested bytes and allocator overhead

The yardstick counts **requested bytes**: each allocation's size as Rust's global allocator sees it. Three layers sit around them (125 entities, baseline at its floor; composed in brackets):

1. **Inside QuickJS** (inside the requested bytes): QuickJS reports 37.5 MB (18.3) of `malloc`, against 27.3 MB (13.0) of its own objects, strings and arrays by its census. The difference, 10.2 MB (5.2), is the fork's small-block arenas. Each block up to 512 B lives in a 4 KB arena with an 8-byte header, and the arenas keep free slots. As an estimate (QuickJS's census counts its objects, not its blocks): about 769 000 headers, 5.9 MB, and 4.4 MB (2.7) of free slots. This is PR #97's "10.9 MB allocator overhead", which it priced from QuickJS's block count. The header carries the reference count and GC mark that used to sit in each object, so for GC objects it is not new overhead.
2. **`RustAllocator`'s header** (inside the requested bytes): 8 bytes on each block QuickJS asks `alloc.rs` for. That is about 10 000 arenas and large blocks, so 0.08 MB.
3. **ESP-IDF's heap** (added on top): TLSF in IDF 5.5 (espressif/tlsf at 2867f68, a PSRAM pool), priced per live block by `tlsf_cost`. Each block costs its size rounded up to 4 bytes, 12 bytes at least, plus the 4-byte size field. Requests of 128 B or more through `malloc` (alignment up to 4) are also rounded up to TLSF's second-level class, a 32nd of their power of two. 8-aligned requests go through `posix_memalign`, which trims back to the request. Over 61 700 live blocks (57 000) this adds **0.38 MB (0.29)** at rest and at the peak. That is the "device" column.

Not priced: fragmentation (the 16-byte gaps `posix_memalign` searches room for and gives back, and free blocks between live ones), and IDF's own heap metadata.

**Method 5 (allocator).** QuickJS's blocks do pass through `alloc.rs`, but only as arenas and large blocks: the fork already serves everything up to 512 B from size-classed 4 KB arenas. A size-class pool in `alloc.rs` would see about 10 000 blocks and could save at most the TLSF cost of them, a few tens of KB. So no prototype was built. What is left is inside the fork, and it has no cheap lever. The fork already frees an arena when its last block goes, so the 4.4 MB (2.7 composed) is free slots spread over partly used arenas: fragmentation, which only moving objects could undo.


## Method notes

- **1. Lazy bodies** (baseline): already in (ADR 0018). `eager` turns them off for this row only (`HostOptions::lazy`, measurement-only, doc-hidden). They save 11.6 MB at the peak.
- **2. Compiled code on storage** (PR #96, main): `Config::store_secret` with the run's `FolderStore` (a warm store, as on a device that has shown the page before). The lazy blobs, 7.2 MB in RAM, leave the heap; 0.11 MB of MAC tables and read window stay.
- **3. Built-in date/time.** No shim had been pushed to `ha-stock-host`, so `ha-fit/intl.js` is the harness's own. It is English and UTC only, and it passes every one of HA's `shouldPolyfill` checks: `getCanonicalLocales`, `Locale` (week info, `variants`), `DateTimeFormat` (`formatToParts`, `formatRange`, the `h11` day-period check, `dateStyle`), `NumberFormat` (scientific units, compact with `roundingPriority`), `PluralRules`, `RelativeTimeFormat`, `ListFormat`, `DisplayNames` and `DurationFormat`. With it, HA requests none of its 10 polyfill chunks and none of the 6 `locale-data` files (the request log), and the page shows the same text ("Weather −24.4 °C · Rainy", "Lights 5 on").
  - The saving is 19.3 MB, not PR #97's 9.55 MB. At 64-bit the census drops 140 000 objects (9.6 MB), 101 000 arrays (7.3 MB), 245 000 properties (4.0 MB), 32 000 strings (2.0 MB) and 19 000 atoms (1.0 MB). The time-zone table is half of it; the polyfills' locale data, their code and their caches are the rest.
  - The shim's own objects stay on the heap and are counted. Read the row as the best case for a native Intl: its data would sit in flash, but its formatter objects could take more heap than this English-only, UTC-only shim's.
- **4. IndexedDB.** `ha-fit/idb.js` is the smallest API a key-value cache uses. A value put is counted, then dropped (as a store on SD would take it off the heap); a get misses, and the page loads the value again. HA's icon cache then writes its packs and stops holding them: −0.5 MB. More packs are touched in a longer session; PR #97 put the ceiling at 3.25 MB if every pack is used.
- **5. Allocator:** see [Pricing](#pricing-requested-bytes-and-allocator-overhead).
- **6. One-screen strip cache:** `Config::strip_margin = 0`, so the cache holds the screen and nothing above or below: 1.19 MB against 2.38. It is a board setting with no code. The 2.38 MB baseline is the unscrolled page; a scrolled one fills the default cache to 3.8 MB (`Config::strip_cache_bytes`), so the saving on a scrolled page is up to 2.6 MB. Scrolling then draws bands as it goes.
- **7. Code constants from flash (bound).** QuickJS's function records (18 900 functions, 2.2 MB with their variable and closure tables; bytecode itself 0.29 MB, since lazy bodies are evicted) and its atom table (33 700 atoms, 1.9 MB, mostly property names from code) are the candidates. The 4.2 MB bound counts all of them. Function records are GC objects with reference counts, and some atoms come from data. Mapping them from flash would need QuickJS to keep a read-only half of each record and a ROM atom table: deep fork work. Recommendation: measure how much of a function record is constant before deciding.
- **8. Plain data (bound).** `ha-fit/drop-data.js` empties, in place, the app's data model: states, entity, device, area and floor registries, services, translations, panels, themes, user and system data, and the socket library's copies of its subscriptions. The heap report after it gives the bound: 0.2 to 0.6 MB, and 0.41 MB of JSON at 500 entities. Far under 3 MB: HA's data is small next to its code and component trees.


## Raw strings shared with the cooked ones (docs/js/code-to-store.md, item 2a)

A tagged template's object keeps a cooked and a `raw` string array; 1 511 of 1 513 raw strings were separate copies of their cooked string (0.46 MB). The fork now makes them one string (ADR 0009, amendment 2026-12-04). Composed (`store,intl,idb,strips`), MB (MiB), wasm32, requested; the same tapes, Node 26 in a Linux container, `--features ha-fit-native-intl` and `ha-fit-native-intl,ha-fit-shadow-dom`, before = the pin `5f30d623`, after = `a0e666a1`. "Capped" is the run at each build's own smallest passing `page_heap`; "uncapped" the first run at 400 MB.

| config | | uncapped peak | uncapped at rest | capped peak | capped at rest | `page_heap` |
|---|---|---|---|---|---|---|
| native Intl, 125 | before / after | 27.41 / 26.93 | 26.71 / 26.23 | 26.88 / 26.42 | 26.54 / 26.08 | 30.5 / 30 |
| native Intl, 500 | before / after | 28.84 / 28.37 | 28.03 / 27.56 | 28.09 / 27.63 | 27.69 / 27.23 | 31.5 / 31 |
| shadow DOM, 125 | before / after | 27.00 / 26.54 | 26.42 / 25.96 | 26.47 / 25.99 | 26.25 / 25.80 | 31 / 30.5 |
| shadow DOM, 500 | before / after | 28.31 / 27.82 | 27.53 / 27.03 | 27.54 / 27.08 | 27.16 / 26.70 | 32.5 / 32 |

- **Peak and rest fall by 0.46 to 0.49 MB in all eight pairs**, the whole of the census's 0.46 MB (the kill rule asks for 0.37). The floor falls by 0.5 MB, the search's step.
- **J2 corpus** (`bench`, wasm32, lazy bodies): peaks and ends are byte-identical before and after (dashboard 305 281 B, Tasmota 402 025, ESPHome 320 520, htmx 799 987), because none of the four uses tagged templates.
- Correctness: QuickJS's `tests.conf` 0 errors and the test262 fast subset 52 known errors in 81 192 runs, the same as the pin, in plain, lazy, forced, stressed and ASan builds (docs/js/compact-arenas.md, "Rerun"); `lazy::tests::template_raw_strings_share_the_cooked_ones` counts the strings with the census.

## Combined measurement on main, 2026-12-07

One fresh run of everything the P4 now ships, to replace the summed estimates (24.8 / 26.0 MB at the peak). Main `e394194` (#136), wasm32, Node 26 in a Linux container, the tapes of the other rows (125 and 500 entities), a primed store per run, search in 0.5 MB steps (`--jobs 4`, boundary clean at all four floors).

**Configuration, exactly:** `measure` built with `--features ha-fit-native-intl,ha-fit-shadow-dom,ha-fit-record-atoms` ("names in the record on") and `ha-fit-native-intl,ha-fit-shadow-dom` ("off"), native and wasm32 builds with the same features; `--methods store,intl,idb,strips` (the shim `intl` is skipped under native Intl, so the composed methods are store, native Intl, `idb`, one-screen strips); real Shadow DOM; compact arenas and function records as on main (chunks 1 and 3 behind the flag). Device pricing: every block of the run replayed through ESP-IDF 5.5's TLSF (`tlsf_replay.c`, espressif/tlsf `2867f68`, `-m32`), one traced run uncapped (`page_heap` 400) and one at the floor, as in compact-arenas.md. The traced runs start after the harness's setup (framebuffer, tape index, store folder) and include the engine's fixed part and the strip cache.

### Floors and totals

MB (MiB). "Peak" and "at rest" are the allocator's, as in the rows above; "TLSF" is the replay (in use at its largest / at rest / address-space high-water). `page_heap` is the smallest passing cap; all checks equal the uncapped run's (nodes 5 996 at 125, 6 170 at 500; refused 0, problems 0).

| names | entities | floor `page_heap` | peak req / device | rest req / device | TLSF peak / rest / high-water | JS heap |
|---|---|---|---|---|---|---|
| **on** | 125 | **26** | 24.29 / 24.57 | 24.07 / 24.35 | **24.77** / 24.41 / 25.83 | 15.86 |
| **on** | 500 | **27.5** | 25.47 / 25.76 | 25.05 / 25.34 | **25.96** / 25.41 / 27.09 | 16.67 |
| off | 125 | 26.5 | 24.88 / 25.16 | 24.64 / 24.92 | 25.35 / 24.98 / 26.64 | 16.43 |
| off | 500 | 28 | 26.02 / 26.32 | 25.61 / 25.90 | 26.51 / 25.97 / 27.62 | 17.23 |

Uncapped (`page_heap` 400, no pressure: bodies are not evicted early, so the peak is higher):

| names | entities | peak req / device | rest req / device | TLSF peak / rest / high-water | JS heap |
|---|---|---|---|---|---|
| on | 125 | 25.62 / 25.90 | 24.30 / 24.58 | 26.10 / 24.65 / 26.76 | 16.09 |
| on | 500 | 26.91 / 27.21 | 25.37 / 25.66 | 27.41 / 25.72 / 28.00 | 16.98 |
| off | 125 | 26.12 / 26.40 | 24.81 / 25.09 | 26.57 / 25.16 / 27.22 | 16.60 |
| off | 500 | 27.39 / 27.69 | 25.91 / 26.20 | 27.89 / 26.26 / 28.61 | 17.52 |

### The flag's own effect (on against off)

- Floor: 0.5 MB lower at both sizes (26 against 26.5, 27.5 against 28).
- At the floor: TLSF peak -0.58 MB (125) and -0.55 (500), at rest -0.57 and -0.56, JS heap -0.57 and -0.56. Uncapped: TLSF peak -0.47 and -0.48. This matches the 0.55 to 0.58 MB of ADR 0025 / code-to-store.md.

### Against the summed estimate

| | 125 entities | 500 entities |
|---|---|---|
| summed estimate (roadmap: chunk 1 + chunk 3, TLSF peak) | 24.78 | 25.96 |
| measured, TLSF peak at the floor | **24.77** | **25.96** |
| measured, TLSF peak uncapped | 26.10 | 27.41 |

The sum held to 0.01 MB. The estimates were taken at the floor, so the comparable figure is the capped one; an uncapped run peaks 1.3 to 1.5 MB higher (it holds more bodies and data when no cap presses it; a device runs with a cap).

### Against the P4 pass line

Two ways to read the total, both on names on:

- **Measured (TLSF peak at the floor).** It holds the strips and the engine's fixed part (the page's allocations after setup). 24.77 MB at 125 entities and 25.96 at 500: **4.83 and 3.64 MB under 29.6 MB** (no margin), **0.77 and 1.96 MB over 24 MB** (safe). The address-space high-water (the TLSF holes included) is 25.83 and 27.09 MB: 3.77 and 2.51 MB under 29.6.
- **Budget (budget-gap.md: floor + strips 1.19 + fixed part outside `page_heap`).** With the fixed part as measured for an empty page (0.40 MB): 27.59 MB at 125 and 29.09 at 500. With the design's 2 MB (truncate.md): 29.19 and 30.69. Names off: 28.09 / 29.59 (0.40 MB) and 29.69 / 31.19 (2 MB). This is the number the board's configured `page_heap` has to cover, not what the page allocates: at 500 entities with a 2 MB fixed part it is 1.1 MB over 29.6 MB, and the safe line is out of reach in both.
- Charged against real, at the allocator's peak (floor runs): the ledger charges 26.05 MB against 24.29 requested at 125 (+1.76), 27.07 against 25.47 at 500 (+1.60); names off 26.56 against 24.88 (+1.68) and 27.63 against 26.02 (+1.61). The charge stays above the bytes everywhere.

### What is left at the peak

Names on, at the floor, requested bytes. 125 / 500 entities:

| consumer | 125 | 500 |
|---|---|---|
| allocator peak | 24.29 | 25.47 |
| JS heap (QuickJS and the host's wrappers, at the peak) | 15.92 | 16.79 |
| strips (one-screen cache) | 1.19 | 1.19 |
| everything else (DOM, style, layout, strings outside the JS heap; the remainder) | 7.18 | 7.49 |

At rest, the JS heap by kind: QuickJS `malloc` **14.07 / 14.92 MB**, of which its census counts 11.44 / 12.12 MB in used blocks, so **arena free slots are about 2.63 / 2.80 MB**; the host's wrappers 0.70 / 0.72 (3 952 / 4 049); blobs 0.16.

| QuickJS census, at rest | 125 | 500 |
|---|---|---|
| objects | 3.65 (79 637) | 3.89 (85 010) |
| properties | 2.02 | 2.19 |
| shapes | 1.22 | 1.28 |
| strings | 1.43 | 1.57 |
| atoms | 1.40 | 1.42 |
| function records | 1.35 (18 766) | 1.36 (18 895) |
| arrays | 0.26 | 0.28 |

The ledger's terms for the non-JS part (budget charges, not bytes): layout `laid` 5.17 / 5.28 MB (694 / 725 boxes, 106 / 84 lines of text, 5 996 / 6 170 nodes, 2 851 / 3 109 of them hidden), the script-made node charge 3.03 / 2.98, shadow data (cascade data and sheets) 0.43 / 0.50, style rules 0.04. The biggest remaining consumers are the JS heap's objects, properties and shapes (6.9 MB of the 14 at 125 entities), layout, the arena free slots (2.6 to 2.8 MB, which only moving objects would recover), then strings and atoms.

### Reproduction

As in [Rerun](#rerun) with `--methods store,intl,idb,strips`, the two feature sets above, `measure ha-fit --jobs 4` per tape, then `HA_FIT_ALLOC_TRACE=<file> ha-fit-run ... --page-heap-mb <400|floor>` and `replay <file>` (compile `tlsf_replay.c` with `-m32 -static` where the container has no 32-bit loader). Source for the ledger and census lines: the `ha-fit-ledger` and `ha-fit-census` output lines of the run.

## The yardstick built like the device (NDEBUG), 2026-12-07

**What changed.** From this date the wasm32 builds of `measure` and the bench compile QuickJS with `NDEBUG`, as the P4 and S3 do (rquickjs `disable-assertions`, crates/embedded-browser-js/Cargo.toml, `cfg(any(target_os = "espidf", target_os = "wasi"))`). Without it, every `JSString` carried QuickJS's 8-byte `JS_DUMP_LEAKS` list link, which the device does not have (docs/js/runtime-strings.md). Host builds keep the asserts and dumps.
- Nothing else changes in the output: `JS_ComputeMemoryUsage` still reports (strings 1.28 MB against 1.43 at rest, 125 entities), and every `ha-fit-*` line keeps its fields.
- **Rows above this section were measured without NDEBUG.** They are 0.3 to 0.45 MB above what the device holds; compare across the date with this table.

**Before / after** (main `d4ad0ed`, JSON strings sized when made in; configuration as in "Combined measurement on main": names in the record on, `store,intl,idb,strips`, TLSF replay). MB:

| | entities | floor `page_heap` | peak req / device | rest req / device | TLSF peak / rest / high-water | JS heap |
|---|---|---|---|---|---|---|
| before (no NDEBUG) | 125 | 26 | 23.98 / 24.26 | 23.75 / 24.03 | 24.45 / 24.10 / 25.63 | 15.55 |
| **after (NDEBUG)** | 125 | **25.5** | 23.58 / 23.87 | 23.36 / 23.64 | **24.06** / 23.70 / 25.36 | 15.15 |
| before (no NDEBUG) | 500 | 27 | 25.04 / 25.34 | 24.63 / 24.92 | 25.53 / 24.99 / 26.60 | 16.25 |
| **after (NDEBUG)** | 500 | **26.5** | 24.63 / 24.93 | 24.22 / 24.51 | **25.12** / 24.58 / 26.25 | 15.84 |

Uncapped (`page_heap` 400):

| | entities | peak req / device | rest req / device | TLSF peak / rest / high-water |
|---|---|---|---|---|
| before | 125 | 25.27 / 25.56 | 23.94 / 24.22 | 25.75 / 24.28 / 26.39 |
| after | 125 | 24.88 / 25.16 | 23.56 / 23.84 | 25.35 / 23.90 / 26.01 |
| before | 500 | 26.49 / 26.79 | 24.96 / 25.25 | 26.98 / 25.31 / 27.76 |
| after | 500 | 26.06 / 26.36 | 24.55 / 24.84 | 26.55 / 24.90 / 27.33 |

- The yardstick falls by 0.39 MB (125) and 0.41 MB (500) at the TLSF peak, and the floors by one step. The page did not change: this is what the device never held.
- Checks: nodes 5 996 / 6 170, refused 0, problems 0, the push and the dialog.
- **J2 corpus** (bench, wasm32, peak bytes, before / after): dashboard 298 651 / 282 251, Tasmota 385 589 / 369 189, ESPHome 305 419 / 289 019, htmx 797 567 / 797 559.
- **The new baseline for later rows:** TLSF peak 24.06 MB at 125 entities and 25.12 MB at 500, floors 25.5 and 26.5 MB.

## Objects 40 bytes, and the JS heap counted whole, 2026-12-07

**The baseline for later rows** (main with objects 40 bytes on 32-bit, #143, docs/js/runtime-objects.md; configuration as in "Combined measurement on main": names in the record on, `store,intl,idb,strips`, NDEBUG, TLSF replay). MB:

| entities | floor `page_heap` | peak req / device | rest req / device | TLSF peak / rest / high-water | JS heap |
|---|---|---|---|---|---|
| 125 | **25** | 22.96 / 23.24 | 22.74 / 23.01 | **23.44** / 23.08 / 24.85 | 14.53 |
| 500 | **26** | 23.96 / 24.26 | 23.55 / 23.84 | **24.45** / 23.91 / 25.49 | 15.17 |

Uncapped (`page_heap` 400): TLSF peak 24.73 (125) and 25.89 (500), at rest 23.28 and 24.24. Checks: nodes 5 996 / 6 170, refused 0, problems 0. This replaces the 24.06 / 25.12 MB of "The yardstick built like the device".

**The JS heap by kind, at rest, now complete.** `JS_ComputeMemoryUsage` used to leave out closures' variables (it added them to `js_func_size`, then overwrote it) and Map/Set state and records (counted as blocks of no size); the fork counts both since `memory-usage-complete` (ADR 0009 amendment), and the census line shows them apart. Requested sizes, as `JS_ComputeMemoryUsage` counts them; 125 / 500 entities:

| QuickJS, at rest | 125 | 500 |
|---|---|---|
| objects | 3.04 (79 637) | 3.24 (85 010) |
| properties | 2.02 | 2.19 |
| shapes | 1.22 | 1.28 |
| strings | 1.30 | 1.42 |
| atoms | 1.22 | 1.24 |
| function records | 1.35 (18 766) | 1.36 (18 895) |
| **closure variables** (var refs, 32 B each, and the closures' var_refs arrays, 0.21) | **1.21** (32 795) | **1.24** (33 549) |
| **Map/Set state and records** | **0.64** (3 007; 10 811 records) | **0.67** (3 219; 11 313 records) |
| arrays (fast-array values) | 0.26 | 0.28 |
| node wrappers, host side (the meter's 186 B each; the cell is 72 B) | 0.70 (3 952) | 0.72 (4 049) |

- Objects are 0.61 / 0.65 MB lower than in "What is left at the peak" (40 bytes each instead of 48). Strings and atoms differ from that table by NDEBUG (8 bytes less per string) and by the strings in Map/Set records and closure variables, now counted.
- The two new rows are 1.85 / 1.91 MB that were in QuickJS's `malloc` but in no row.

## The charge closer to the bytes, 2026-12-08

The page budget's over-charge on script-built pages, cut (docs/js/budget-gap.md, "Third pass"): text next to text is charged by where it sits, not by who made it, and text scripts write is charged a bound on its layout when written. Same configuration as above (names in the record on, `store,intl,idb,strips`, NDEBUG). MB:

| entities | floor `page_heap` before → after | peak req / device at the floor | rest req |
|---|---|---|---|
| 125 | 24.5 → **24.0** | 22.53 / 22.81 | 22.30 |
| 500 | 25.5 → **24.5** | 23.42 / 23.71 | 23.01 |

The bytes did not change (peaks within 0.08 MB of the runs at the old floors); checks as above, refused 0, problems 0. Not replayed through TLSF.

## Tapes re-recorded, 2026-12-26

The scratchpad copies of the tapes were lost, so both were recorded again exactly as in [Rerun](#rerun) (HA 2026.11.3 at the same digest, `demo:`, 375 `input_boolean`s added for 500; a fresh container bound to 127.0.0.1, removed afterwards). They now live in the Docker volume `eb-ha-tapes` (`/e125`, `/e500`, each `tape` and `tokens.json`). The layout matches `reference.txt` at both sizes. The floors on these tapes (main `54344cb`, composed `store,intl,idb,strips`, native Intl, real Shadow DOM, 0.5 MB steps) are **24.5 MB at 125 entities** (peak / rest 23.28 / 23.07) and **25.5 MB at 500** (24.31 / 23.82): 0.5 MB above the old tapes' 24.0 / 25.0 with the same nodes, hidden and boxes, so a recording difference, not a regression; compare later rows with these. The web-API batch (#192 to #197) left them unchanged (23.27 / 23.05 and 24.31 / 23.84).

## Floors after the root and detached-text refit, 2027-01-01

Roadmap `js-ha-overcharge-refit` (docs/js/budget-gap.md, "Shadow roots and detached text"): `ROOT_WEIGHT` 1 364 → 468 B a shadow root and `DETACHED_LEAF` 240 B (from 460) for detached text and comment nodes. Composed with the real Shadow DOM (`ha-fit-native-intl,ha-fit-shadow-dom`, methods `store,intl,idb,strips`), single runs in 0.1 MB steps, each traced and replayed through ESP-IDF 5.5's TLSF (`tlsf_replay.c`); main's weights built from the same tree for the comparison.

| | entities | smallest passing `page_heap` | TLSF in use max / high-water at it | on the 0.5 MB grid |
|---|---|---|---|---|
| main | 125 | 24.6 MB | 23.64 / 24.78 MB | 25.0 |
| this change | 125 | **24.2 MB** | 23.71 / 24.84 MB | **24.5** |
| main | 500 | 25.5 MB | 24.73 / 26.00 MB | 25.5 |
| this change | 500 | **25.0 MB** | 24.73 / 25.94 MB | **25.0** |

- **The bytes are the same** (in use at the peak 23.2 and 24.3 MB); the charge falls. At main's floors the ledger falls 8.32 → 7.86 MB (125) and 8.53 → 8.09 MB (500): the shadow term 0.45 → 0.15 and 0.53 → 0.21 MB, the hidden term 1.08 → 0.84 MB at 125 (detached text and comments no longer charged as elements). The script's charge falls 2.44 → 2.24 and 2.48 → 2.29 MB (detached 0.78 → 0.57 and 0.77 → 0.57). The measured check's `real` is unchanged to 0.02 MB.
- **Below the floor** the run ends with a refused script write (`page heap exhausted` at `importNode`), 1 refusal and 3 to 8 problems at 24.1 (125) and 24.9 (500), as before.
- **The P4's 26 MiB `PAGE_HEAP` at 500 entities:** passes, TLSF in use max 24.77 MB and high-water 25.97 MB (main: 24.77 / 25.83). High-waters of single runs move 25.9 to 26.1 MB between caps (25.0 to 26), as in ADR 0030's earlier amendment; the margin outside `page_heap` for holes is the one that amendment sets.
- **Method note:** `measure`'s cargo build keys a path package by its workspace-relative path, so two trees built into one `CARGO_TARGET_DIR` reuse the first tree's `embedded-browser` when the second's files are older: a comparison of two trees needs a target directory each.

## Rerun

```sh
# 1. Record (once per instance, against a test instance only):
docker run -d --name eb-ha-fit -p 127.0.0.1:18124:8123 -v <s>/config:/config \
  ghcr.io/home-assistant/home-assistant@sha256:24e541ddae5818bf8eb27898b9ba00d0c344a655aa5097e9e9bd4b19356be847
#    onboarding over REST; tokens.json = the token reply plus hassUrl, clientId and "expires" far ahead
cargo build --release -p embedded-browser-sim --features js-lazy-functions
EB_RECORD=<s>/e125.tape target/release/embedded-browser-sim --js --no-keyboard \
  --user-agent "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36" \
  --cache-dir <s>/c --seed-storage http://127.0.0.1:18124 hassTokens <s>/tokens.json \
  --limit page_heap=400M --limit script_bytes=4M --limit subresources=2000 --limit subresource_bytes=8M \
  --js-option stream_queue=4194304 --js-option stack=1048576 --js-option load_ms=600000 \
  --headless http://127.0.0.1:18124/ --out <s>/x.png --wait 30000 --eval state.js --wait 15000 \
  --eval state.js --eval tap.js --wait 10000
#    with `light.bed_light` toggled over REST during the second wait; then `docker rm -f eb-ha-fit`
# 2. Measure (Linux; the measure binary and Node 26 in one place, the tapes on a local disk):
cargo build --release -p measure --features ha-fit
RUSTFLAGS="-C link-arg=-zstack-size=16777216" cargo build --release -p measure --features ha-fit --target wasm32-wasip1
#    <w> holds m.wasm (the wasm build), e125.tape, tokens.json; run from the repo root
HA_FIT_DATA=<w> target/release/measure ha-fit --wasm <w>/m.wasm --tape <w>/e125.tape \
  --tokens <w>/tokens.json --work <w>/fit-e125 --methods store,intl,idb,strips --jobs 4
#    --methods: any of store, intl, idb, strips, eager; empty for the baseline
#    bounds: HA_FIT_DATA=<w> node tools/measure/wasi-run.mjs <w>/m.wasm ha-fit-run --tape /data/e125.tape \
#      --tokens /data/tokens.json --store /data/b --methods store,intl,idb,strips --bounds
#    the code census (docs/js/flash-code.md chunk 0): add the feature `ha-fit-code-census` to both builds
#    (`--features ha-fit-native-intl,ha-fit-code-census`); `ha-fit-run` then prints `ha-fit-code-census at=peak|end|rest`
#    lines and a table
#    real Shadow DOM: `--features ha-fit-native-intl,ha-fit-shadow-dom` for both builds; `HA_FIT_SHOT=<prefix>`
#    writes the screen after the push and after the tap (`<prefix>-push.png`, `<prefix>-tap.png`; the image
#    buffer, 2.4 MB, then counts in that run's peak)
```

Paths under `HA_FIT_DATA` are seen as `/data` inside the wasm run. Here it ran in a `node:current-bookworm-slim` container with a Linux build of `measure`; three things to know:
- Node's WASI on Windows has no `fd_readdir`, which the store needs (`HA_FIT_NODE` can point `node` elsewhere, such as `docker exec <name> node`).
- Node 22 crashed (SIGSEGV) in these runs; Node 26 did not.
- Keep the tapes and work folder off a Windows bind mount: the replayer reads the tape per request, and a run went from 25 s to 7 minutes over it.
