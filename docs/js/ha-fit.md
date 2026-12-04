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
- **A finding on the way:** the default user agent said Chrome 130. HA 2026.11 serves its modern build only to Chrome 132 or later; with Chrome 130 it served the ES5 build, which stops on the launch screen. The default is now Chrome 140 (`DEFAULT_USER_AGENT`), as in all runs here.


## The yardstick

**Workload.** HA's stock frontend (2026.11.3, `demo:` config) in the real host: the core, `QuickJsHost` with modules, web components and lazy bodies (the P4 `js` set plus web components), the large-sites preset (`HostOptions::large_sites`), wasm32 (4-byte pointers, `u64` aligned to 8 as on riscv32), under `tools/measure`'s counting allocator.

**Scenario** (as in [ha-stock-real-host.md](ha-stock-real-host.md), capped fit): load the Overview and run 150 s; a state push (`light.bed_light` toggled), 30 s; a tap (`action` on the first tile card, which opens the more-info dialog and imports its chunks), 10 s.

**Pass** (each run against an uncapped run of the same configuration):
- the probes after the load and after the push find the same elements, cards (`hui-*-card` counts) and states as the uncapped run;
- the push changed `light.bed_light`; after the tap the dialog exists and the page has the uncapped run's node count;
- no facade write refused (the core's `script write refused` log line), no out of memory, no `function body unavailable`;
- the same requests missing from the tape as the uncapped run (none, in practice).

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
```

Paths under `HA_FIT_DATA` are seen as `/data` inside the wasm run. Here it ran in a `node:current-bookworm-slim` container with a Linux build of `measure`; three things to know:
- Node's WASI on Windows has no `fd_readdir`, which the store needs (`HA_FIT_NODE` can point `node` elsewhere, such as `docker exec <name> node`).
- Node 22 crashed (SIGSEGV) in these runs; Node 26 did not.
- Keep the tapes and work folder off a Windows bind mount: the replayer reads the tape per request, and a run went from 25 s to 7 minutes over it.
