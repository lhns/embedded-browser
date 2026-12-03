# Home Assistant's real frontend on the P4: what it would take

Owner goal (2026-12-02): run Home Assistant's own frontend on the P4 panel. No proxy and no remote server. Load what matters first, leave the rest out or swap it to the SD card. This is the measurement before choosing a route. Date: 2026-12-02.

**Update 2026-12-03:** the stock frontend has since run in the real browser on the host: [ha-stock-real-host.md](ha-stock-real-host.md) (it renders; 54.9 MB at 32-bit, far over the P4).

It follows [home-assistant.md on branch `ha-design`](https://github.com/lhns/embedded-browser/blob/ha-design/docs/js/home-assistant.md) (PR #84, not merged). That doc called the real frontend a dead end because loading all 128 chunks of the default dashboard eagerly costs 11.27 MiB of QuickJS RAM at 32-bit. This doc measures what actually runs, what stays live, and what the page costs.

**Test instance:** Home Assistant 2026.11.3 (frontend 20261028.8), the same image digest as `ha-design`, `default_config:` plus `demo:` (125 entities), in a fresh container `eb-ha`. It was removed afterwards with its image. No real install was contacted, and no token or HA code is committed.

**Units:** MiB everywhere (written MB in the tables of docs/m1, the same unit). QuickJS figures are 32-bit (wasm32-wasip1 under Node, as the heap-cap gate) unless marked x86_64.

## Short answer

- **The dashboard runs 1.8 MB of HA's 4.4 MB of loaded JS.** Chrome precise coverage, the default dashboard ("Overview", `/home/overview`) plus one light toggle: 125 chunks loaded, 116 run more than their top level. 5 342 of 18 150 functions run; their source is 1.78 MiB of 4.30 MiB (41 %).
- **QuickJS RAM for code:**
  - all 125 chunks, eager, from stripped bytecode: **10.90 MiB**;
  - only the functions that ran (the others emptied): **6.13 MiB**;
  - a QuickJS fork that instantiates a function on its first call: **about 4.2 to 4.4 MiB**, saving 6.5 MiB against eager.
- **Live data is the binding number, and it is large.**
  - Chrome: about **7.2 MiB** of JS objects, strings, shapes and closures, with native `Intl`.
  - QuickJS, the real frontend rendered in the M0 harness: **about 13.7 MiB**, an upper bound.
- **The page:** 4 444 nodes with the shadow trees (1 190 elements, 258 shadow roots). By our ledger weights that is **3.62 MiB**.
- **Why the harness rendered nothing in `ha-design`:** two harness problems, not missing APIs.
  - The M0 stub DOM gives `Event.prototype.detail` a getter with no setter. HA's `fireEvent` does `new Event(...)` and then `event.detail = x`, which throws in strict mode. That broke `hassConnected` before it subscribed to anything.
  - The fixtures had no reply to `frontend/get_system_data` `key: home`, which the new home panel waits for.

  With both fixed, the real frontend renders the whole dashboard in QuickJS: 1 211 elements and 26 cards, as in Chrome.
- **Fit at the 18 MiB planning ceiling (engine + page + JS + strips):** none of the real-frontend routes fits at the measured live data.
  - The best one, a lean build plus the lazy fork plus native `Intl` plus a one-screen strip cache, comes to 16.7 to 21.9 MiB. It fits only if live data is near Chrome's figure.
  - At a 24 MiB ceiling that route fits across the whole range, and the stock frontend with the lazy fork fits at the low end.
- **Recommendation:** keep HA-lite (PR #84) as the route that ships. Do not start the engine walls yet. First run one spike that pins live data for a lean build in QuickJS (route 3), and decide on that number.

## Method

Scripts are in `tools/js-spike/ha/` (see [Rerun](#rerun)). The frontend itself stays in the scratchpad.

| step | tool | what it does |
|---|---|---|
| render and toggle in Chrome | `measure.mjs` | headless Chrome 158, 1024x600, English, a test user's tokens seeded in `localStorage`. Over CDP it does six things: <ul><li>starts `Profiler.startPreciseCoverage` (`callCount`, function granularity) before navigating;</li><li>waits 25 s on `/`, which routes to `/home/overview`;</li><li>takes coverage, a census of the deep DOM, a GC and a heap snapshot;</li><li>clicks "Lights" and then the first light tile's icon (`light.bed_light` toggled off to on, confirmed in `hass.states`);</li><li>takes coverage again;</li><li>records every WebSocket frame and request.</li></ul> |
| executed bytes | `cov.mjs` | the union of both coverage snapshots. Each function's range is painted inner over outer, so executed bytes are those of functions that ran, less nested functions that did not. |
| by source module | `attrib.mjs` | maps executed bytes to original sources through the chunks' `.map` files |
| V8 heap | `heap.mjs`, `heap_code.mjs` | self size by kind, and a dominator tree (Cooper–Harvey–Kennedy) for the retainers |
| executed-only chunks | `stub.mjs` (acorn) | gives every function Chrome never ran an empty body (12 801 functions, all matched to the coverage ranges) |
| QuickJS RAM | `examples/ha_real.rs` | `code`: compile, write stripped bytecode, load all into one runtime, print the `JSMemoryUsage` delta. `source`: compile from source, kept as the harness does. `empty`: the cost of one empty function. |
| harness trace | `index-trace.html`, `mk_fixtures_cdp.py`, `ha_gate run` (copied unchanged from `ha-design`) | logs every WebSocket message and every hass update of `<home-assistant>`. The fixtures come from Chrome's real frames. |

Two Chrome runs agree within 0.1 % on executed bytes (1 824.7 and 1 824.2 KiB), so one is reported.

## 1. Executed code

| set | chunks | source | functions | ran |
|---|---|---|---|---|
| first render | 123 | 4.29 MiB | 18 098 | 5 194 functions, 1.76 MiB of source (41.0 %) |
| render plus "Lights" plus the toggle | 125 | 4.30 MiB | 18 150 | 5 342 functions, **1.78 MiB** of source (41.5 %) |

- **Touched:** all 125 chunks run their top level, because an ES module evaluates on import. 116 of them run at least one function beyond that.
- **Where the executed bytes are** (source maps; KiB executed of KiB loaded):

  | origin | executed | loaded | note |
  |---|---|---|---|
  | `app` chunk (shell, router, state mixins, Lit) | 453 | 603 | 75 % runs |
  | `@home-assistant/webawesome` (UI components) | 171 | 273 | |
  | `echarts` + `zrender` | 132 | 740 | charts on the overview's summary cards |
  | `src/panels/lovelace/*` (cards, features, views, strategies, `hui-root`) | about 270 | about 520 | the dashboard proper |
  | config, editor, charts, data tables, dialogs, logbook, layouts | 149 | 374 | imported eagerly by the shell and the sidebar |
  | `core-js` | 52 | 88 | polyfills QuickJS-ng does not need, mostly |
  | `@vvo/tzdb` | 50 | 52 | the time-zone list, as code |
  | `@codemirror/*` | about 20 | about 300 | the code editor, loaded by the dashboard |

  The per-chunk list is in `cov.mjs`'s output.
- **The dashboard used for the measurement:** the default dashboard of HA 2026.11 is the generated home panel ("Overview", areas and summaries). It has no toggle on its first screen, so the toggle goes through "Lights" (the `/light` panel, 6 tiles). `/lovelace/0` redirects to it too.
- **Why 125 chunks here and 128 in `ha-design`:** `ha-design` counted every URL requested on its run, under a different `Accept-Language`. The frontend picks its chunks per run, by locale and features. The code figures below are for this run's 125.

## 2. Live data

### Chrome (V8, after a GC; the heap snapshot after first render)

| part | MiB |
|---|---|
| V8 JS heap (`usedSize`) | 14.6 |
| of it: code (bytecode 1.15, machine code 0.89, feedback vectors 0.72, scope infos, constant pools, boilerplates, shared function infos) | about 6.5 |
| of it: **JS objects** (plain objects 1.22, closures 1.05, strings 1.98, maps and descriptors 1.37, property and element arrays 1.53) | **about 7.2** |
| script sources, outside the JS heap (`ExternalStringData`, kept by V8 for lazy compiling) | 7.18 |
| Blink (DOM, style, layout; cppgc) | 4.8 |

- **Top retainers:** apart from the script sources (one external string per chunk, 0.2–1.2 MiB each), no single JS object retains more than 0.23 MiB.
  - The largest are translation tables (`Object.en`, 0.17 and 0.11), `Intl.DisplayNames` with its locale data (0.13; Chrome lacks it natively for HA's needs) and `<home-assistant>._localizationCache` (0.06).
  - The rest is spread over Lit template instances and per-element state.
  - So no single data structure is a lever. Live data scales with what is rendered and with the hass model (125 states, services, registries, translations).

### QuickJS (32-bit, the real frontend rendered in the M0 harness)

With the [fixes below](#4-why-the-harness-rendered-nothing), `ha_gate run` loads 132 chunks and renders the dashboard: 1 211 elements with their shadow trees, 26 `hui-card`, 10 `hui-home-summary-card`, 3 area and 3 tile cards.

| term | MiB | how |
|---|---|---|
| page heap at the end, after a GC (stub DOM's baseline excluded) | 47.78 | `ha_gate run` on wasm32 |
| − code compiled from source, source kept (132 chunks) | −26.49 | `ha_real source` on the same 132 chunks |
| − fixtures held by the harness (translations, locale and tz JSON, WebSocket replies) | −5.28 | the same fixtures under an empty page |
| − stub DOM nodes (about 4 444 nodes at about 545 B, synthetic page of hosts with shadow trees) | −2.3 | synthetic page, 1 000 hosts |
| **= HA's live data in QuickJS** | **about 13.7** | an upper bound: HA's nodes carry more attributes and listeners than the synthetic ones |

- **What it includes:**
  - the `Intl` polyfills' state with the parsed time-zone data, which is 1.32 MiB by itself (`JSON.parse` of `add-all-tz.json` measured alone);
  - the hass model;
  - the translations;
  - Lit's template instances and per-element state.
- **Against Chrome:** QuickJS holds about 1.6–1.9× Chrome's 7.2 MiB, as expected. A 32-bit `JSValue` is 8 bytes against V8's 4-byte compressed tagged values, and QuickJS has no in-object properties.
- **Range used for the fit:** 7.2 MiB (Chrome's figure, the floor) to 13.7 MiB (measured upper bound).

## 3. The page

Deep DOM census in Chrome after first render (`measure.mjs`), weighed with the styled-bound weights of [docs/m1/truncate.md](../m1/truncate.md):

| what | count | weight (B) | KiB |
|---|---|---|---|
| shown boxes | 569 | 2 910 | 1 617 |
| shown inline elements (`display: inline` or `contents`) | 245 | 1 610 | 385 |
| `display: none` and their subtrees (dialogs, the collapsed menu) | 35 + 341 | 380 | 140 |
| whitespace-only text (from Lit templates) | 2 033 | 280 | 556 |
| shown text | 85 nodes, 487 B | 41 per byte | 20 |
| comments (Lit's part markers) | 878 | 380 | 326 |
| shadow roots, counted as nodes that make nothing | 258 | 380 | 96 |
| `::before` / `::after` | 7 | 980 | 7 |
| CSS rules: 617 adopted (53 constructed sheets shared per component), 63 in `<style>`, 51 in the document | 731 | 790 | 564 |
| **total** | | | **3.62 MiB** |

- **Other counts:** 297 custom elements, 271 `<slot>`, 40 inline `<svg>` icons (each `svg` > `g` > `path`), and a maximum depth of 35.
- **After the toggle** (the `/light` panel) the page is 558 elements and 112 shadow roots, about half.
- **What a lean build saves on the page:**
  - no sidebar and no app shell;
  - whitespace stripped from the templates (556 KiB of whitespace text nodes).

  It would bring the first screen to about 2.8 MiB.

## 4. Why the harness rendered nothing

`ha-design` ended with `<home-assistant>`'s shadow root holding only a Lit marker and `hass.states` empty. The cause was not traced then.

`index-trace.html` hooks the real `home-assistant` class once it is defined. HA's scoped-registry polyfill hands the native registry a stand-in class, so hooking `define` misses it. The trace shows the following.

1. **`hassConnected` throws:** `TypeError: proxy: cannot set property` at `fireEvent` (`app.js` 2:31410, `src/common/dom/fire_event.ts`).
   - HA creates `new Event(type, ...)` and then assigns `event.detail = detail`.
   - In a browser `Event.prototype` has no `detail`, so that makes an own property.
   - The M0 stub (`harness/stub_dom.js`) defines `detail`, with every other event field, as a getter on `Event.prototype` with no setter. Its proxy's `set` trap returns `false`, which throws in strict-mode module code.
   - `hassConnected` dies before `subscribeEntities`, `subscribeConfig` and the other subscriptions, so `hass` stays at its defaults. The WebSocket traffic itself was fine: every reply, the 125 states included, arrived.
   - **The J2 host does not have this bug:** it puts event fields on the event as own properties (`host/events.rs`).
   - A page-side setter (`index-trace.html`, on by default) is enough to get past it. The stub is not changed here.
2. **The home panel waits for `frontend/get_system_data` `key: home`:**
   - With the `detail` fix and `ha-design`'s fixtures, HA fills `hass` (125 states, user, services, panels, config) and renders `<home-assistant-main>`, but stops at 23 elements.
   - Its fixtures were recorded from an older message list. The current frontend also sends:
     - `frontend/get_system_data` (`home`, `security`);
     - `http/config`, `energy/get_prefs`, `brands/access_token`;
     - `lovelace/info`, `labs/subscribe`, `usage_prediction/common_control`;
     - a `render_template` for the welcome heading.
   - Fixtures built from Chrome's real frames (`mk_fixtures_cdp.py`) render the full dashboard. Dropping only the `get_system_data` rows brings it back to 23 elements, so that reply is the gate.
3. **What still fails after that** (the dashboard renders anyway):
   - `ElementInternals` is missing: 24 "Element internals are not supported" errors and `willValidate`/`validity` of `undefined` in form-associated controls (`connectedCallback`).
   - Ten fetches of `/static/mdi/*.json` icon packs (529 KB of JSON) were not in the fixtures, giving "Unexpected end of JSON input".

So `ha-design`'s stall was a harness bug and a fixture gap, not a missing engine API. The real walls are below.

## 5. QuickJS RAM for code

| set | chunks | source | stripped bytecode (flash or SD) | in RAM, 32-bit | of which function bytecode | atoms |
|---|---|---|---|---|---|---|
| all loaded, eager (Chrome's set) | 125 | 4.30 | 5.29 | **10.90** | 2.41 | 1.22 |
| all loaded, eager (the harness's set: Chrome's plus 8 `@formatjs` polyfill chunks QuickJS needs, less 2 Chrome-only) | 132 | 4.88 | 6.04 | 12.36 | | |
| the same, compiled from source, source kept | 132 | 4.88 | — | 26.49 | | |
| **only the functions that ran** (Chrome's set, others emptied) | 125 | 1.95 | 2.78 | **6.13** | 0.91 | 0.94 |

x86_64 for comparison: 13.10 MiB eager, 7.52 MiB executed-only.

- **What an emptied function still costs:** 159 B of RAM and 32 B of bytecode each (`ha_real empty 3000`): its `JSFunctionBytecode`, the closure-variable and argument definitions, and a constant-pool slot in its parent. The 12 801 emptied functions therefore hold 1.94 MiB of the 6.13.
- **A lazy-instantiation fork:**
  - **What it does:** the parent's constant pool keeps a placeholder for a function that has not run yet (offset and length into the bytecode blob, about 16 B). The function's bytecode is read and its atoms remapped on the first `OP_fclosure`.
  - **RAM:** 6.13 − 12 801 × 143 B ≈ **4.38 MiB**, and about 4.2 MiB if the placeholder costs nothing. It saves **6.5 to 6.7 MiB** (60 %) against eager.
  - **Where first-call bytecode comes from:** the stripped blob (5.29 MiB) stays on flash or SD. A read on first call means a short stall the first time a dialog or card type is used.
  - **Effort:** roughly 2 to 4 weeks in `quickjs.c` (`JS_ReadFunctionTag` and the closure opcodes), with the atom table of the blob kept in RAM (4 B per atom). It is then a QuickJS fork to keep up to date.
- **`Intl` on top:**
  - **Eager:** the formatjs polyfills add 1.46 MiB of eager code (12.36 − 10.90, less 2 small chunks).
  - **Lazy:** under the lazy fork, about half of that (an estimate; Chrome does not run the polyfills, so their executed share was not measured).
  - **Data:** the time-zone data adds 1.32 MiB parsed. That is counted in live data above.
- **Caveat:** the executed-only set was not run in QuickJS. QuickJS would run some polyfill paths that Chrome skips, so 6.13 MiB is an estimate from Chrome's coverage, not a QuickJS execution.

## 6. A shell-less entrypoint: the Cast receiver

- **Licence:** HA's frontend repository is Apache-2.0 (the GitHub API's licence field for `home-assistant/frontend`). A derived build can be distributed with the notice.
- **What `cast/src/receiver/` is:** the Google Cast receiver app. It is built separately (served from `cast.home-assistant.io`), not shipped in `hass_frontend`.
  - **`entrypoint.ts`:** creates `HcMain`, and a `cast-media-player` for media.
  - **`layout/hc-main.ts`:**
    - extends `HassElement`, the same state mixins as the full app;
    - connects with `createConnection` and `getAuth` from `home-assistant-js-websocket`;
    - loads the dashboard with `getLovelaceCollection` (default strategy `original-states`), `loadLovelaceResources` and the custom-card support.
  - **`layout/hc-lovelace.ts`:** renders only `hui-view-container`, `hui-view-background` and `hui-view` for one view, with a stub `Lovelace` object (no edit mode).
  - **Cast-specific parts:** the Cast framework (`cast_framework.ts` loads Google's CAF receiver SDK), and credentials sent by the Cast sender.
- **What it leaves out:** the sidebar, the app shell and router, the panels, config, the editors and the more-info dialogs, unless a card opens them.
- **For the panel:** a new entrypoint modelled on `hc-main` plus `hc-lovelace` (about 150 lines). It would:
  - drop Cast;
  - take the refresh token from `localStorage`, as HA-lite does;
  - render the `home` or a stored dashboard.

  The build is a fork of HA's rspack config with that entry.
- **What it would save (estimated from the source-map attribution above, not built):**
  - **Code:** the sidebar, config, editor, data-table, logbook and layouts (149 KiB executed), `echarts` (132 KiB, unless the home summaries keep their charts), `@codemirror` (about 20), `core-js` (about 50) and `tzdb` (50). About 23 % of executed code.
  - **Page:** the sidebar.
  - **Live data:** none of the hass model, which `HassElement` still builds in full (all states, services, registries, translations).
- **Where it is served from:** HA's `/local/` as HA-lite is, or from the panel's flash or SD as precompiled bytecode.
  - A device-served build needs the same-origin rule to treat it as HA's origin.
  - Under `/local/` it needs the bytecode cache (section 7, cold compile).

## 7. The walls

Effort is for one engineer, from what is known now. Flash and heap are on the P4.

| wall | what HA needs | measured here | options and effort |
|---|---|---|---|
| **ES modules and dynamic `import()`** | 125–132 chunks; rspack computes chunk URLs at run time | — | J2 has no modules (ADR 0011). With the chunks installed on flash or SD, QuickJS's synchronous loader works: a loader over a local chunk store, 1–2 weeks. Fetching chunks over the network needs the async shim `ha-design` describes. |
| **Custom elements** | 297 instances; HA also installs a scoped-registry polyfill (12 KiB executed) | — | Registry, upgrades, `connectedCallback` and the other reactions in the J2 host: 1–2 weeks. Heap: per-element state in JS, inside live data. |
| **Shadow DOM** | 258 roots, 271 `<slot>`, 53 constructed sheets with 617 rules. The loaded chunks hold 757 `:host`, 156 `::slotted` and 108 `::part`. | 82 of 185 `createRenderRoot` overrides already return `this` (light DOM) | <ul><li>**(a) Engine:** Blitz stubs every Stylo shadow hook (`ha-design`). It needs a shadow-root node kind, per-root cascade, the flat tree in layout, paint, hit testing and events, `:host`, `::slotted` and `::part`, constructable sheets and retargeting. 4–8 weeks in the fork; the heap is per-root cascade data, small at 53 shared sheets.</li><li>**(b) Light-DOM build transform:** Lit's `createRenderRoot(){return this}` on every class, CSS rewritten (`:host` to the tag, `::slotted(x)` to `> x`, `::part` to classes), and slots replaced by hand-placed children. Lit does not distribute light children into a light-DOM template, so every slotting component (`ha-card`, the tiles, the lists) must be changed. 3–6 weeks, then work at every HA release.</li><li>**(c) ShadyDOM:** tens of KiB more code and JS state per node, against live data that is already over budget. Not recommended.</li></ul>(a) is the one that stays correct across HA releases. |
| **`ElementInternals`** | form-associated controls (switches, sliders, text fields) | 24 errors in the harness | `attachInternals`, `setFormValue` and `setValidity` on the host: days. |
| **`Intl`** | `DateTimeFormat` (with `timeZone`, `__addTZData`), `NumberFormat`, `PluralRules`, `RelativeTimeFormat`, `ListFormat`, `DisplayNames`, `Locale` | polyfills: 8 chunks, 617 KiB of source, +1.46 MiB eager code; tz data 1.32 MiB parsed; per-locale JSON | <ul><li>**(a) Keep the polyfills:** the heap cost above; with the lazy fork about +0.7 MiB code plus the 1.3 MiB of data.</li><li>**(b) Native in the firmware, English and the board's time zone only:** a Rust `Intl` subset in the JS host. No heap; flash a few hundred KiB with hand-written English data, 1–2 MB with `icu4x` compiled data. 2–3 weeks.</li></ul>(b) moves 2–3 MiB of heap to flash. |
| **Inline SVG icons** | 40 `ha-svg-icon` on the first screen, each one `<path d>` | — | Our Blitz build has SVG off. A path-only painter (kurbo parses `d`, vello_cpu fills) for `<svg>` with `path` children: about 1 week, no new dependency. Full `usvg` costs more flash and is not needed for MDI icons. |
| **`MutationObserver` / `ResizeObserver`** | `ResizeObserver` for card and section sizing; `MutationObserver` in a few components | (stubs in the harness) | `ResizeObserver` after layout, through the core's resolve: about 1 week. `MutationObserver` with records: about 1 week. Small heap. |
| **The 64 KB stream bound** | start-up replies: translations `entity_component` 62.1 KB, `get_services` 56.0 KB, device registry 44.6 KB, `subscribe_entities` 35.4 KB, icons 16.1 KB. With `coalesce_messages` Chrome received **155 KB and 69 KB frames**; 246 KB in all at start-up. | | Raise the bound per board on the P4 (256 KB, from the margin), or strip `coalesce_messages` from `supported_features` in a lean build. Hours; 256 KB transient heap. Real installs grow with entities. |
| **Cold compile on the P4** | the source must be compiled once | 4.88 MiB of source (132 chunks); the J1 figure is 0.22–0.44 s per 100 KB | **11–22 s** from source, against J2's 5 s budget per load. Compiling only what runs is not possible without a lazy parser; QuickJS compiles whole modules. |
| **Bytecode cache on SD** | precompiled stripped bytecode | 6.04 MiB (all), 2.78 MiB (executed) | j2-design section 7 already designs it (`BlobStore`, keyed hash, MAC). Loading bytecode is about 20× faster than compiling (M0: htmx), so about 0.5–1 s plus about 0.3 s to read 6 MiB from SD. 1–2 weeks. Needed by every route here, and the base the lazy fork reads from. |
| **Lazy-function fork of QuickJS** | | saves 6.5–6.7 MiB of code RAM | 2–4 weeks, then fork upkeep (section 5). |
| **J2 limits** | `js_heap` 1.5 MB, the 5 s JS budget | the dashboard needs 4.4–5 MiB of code and 7–14 MiB of live data | Per-page or per-origin limits for an installed HA app: days, once the rest exists. |

## 8. What can swap to the SD card

| data | size here | on SD? |
|---|---|---|
| stripped bytecode of every chunk | 6.04 MiB (5.29 without the `Intl` polyfills) | **yes.** Eager loading copies it into RAM anyway (QuickJS rewrites atoms in place, `JS_READ_OBJ_ROM_DATA` is a no-op). With the lazy fork, the 3.2 MiB of functions that never run stay on SD for good. |
| bytecode of the functions that run | 2.78 MiB on SD, about 4.4 MiB once loaded | no: loaded functions live in the heap |
| icon packs (`/static/mdi/*.json`) | 3.25 MB in all, 529 KB fetched by this dashboard | yes, as a local cache; parsed entries are live data |
| translations and locale JSON | about 0.4 MB (English) | yes, as files. The parsed result is live data. |
| time-zone data | 1.35 MB JSON, 1.32 MiB parsed | yes as a file; with native `Intl` (wall 5b) it is flash, not heap |
| fonts | (already in flash on the P4) | no need |
| decoded images off screen | 8 B per pixel (none on this dashboard) | possible, as `streaming-and-images.md` keeps them; not needed here |
| strip cache (scroll buffer) | 3.63 MiB at 1024x600 | possible but poor: the SD is read on every scroll, and writes wear it. Shrinking the cache to one screen (1.25 MiB) is the better lever for an app-like page that barely scrolls. |
| **live JS objects** (hass model, Lit instances, element state) | 7.2–13.7 MiB | **no:** the GC walks every object and pointers are raw |
| **DOM, style and layout** (the page) | 3.62 MiB | no |

## 9. Routes, ranked

The fit is engine fixed 2.0 + page + JS code + JS live data + strips, in MiB. Live data is shown at both ends of its range: Chrome's 7.2 and the measured upper bound of 13.7 (less what a route removes).

| # | route | code | live | page | strips | total | 18 MiB | 24 MiB |
|---|---|---|---|---|---|---|---|---|
| 1 | **Lean build + lazy fork + native `Intl` + one-screen strip cache** | 3.4 (4.4 × 0.77) | 7.2–12.4 (no tz data) | 2.8 | 1.25 | **16.7–21.9** | only at the low end | **yes** |
| 2 | the same with the full 3.63 MiB strip cache | 3.4 | 7.2–12.4 | 2.8 | 3.63 | 19.0–24.2 | no | yes (at the edge) |
| 3 | stock frontend + lazy fork + bytecode cache (polyfilled `Intl`) | 4.4 + 0.7 | 7.2–13.7 | 3.62 | 3.63 | 21.6–28.1 | no | low end only |
| 4 | stock frontend, eager, from bytecode | 12.36 | 7.2–13.7 | 3.62 | 3.63 | 28.8–35.3 | no | no |
| 5 | stock frontend compiled on the device, source kept | 26.49 | 7.2–13.7 | 3.62 | 3.63 | 43–49 | no | no |
| — | HA-lite (PR #84), for reference | 1.5 (code and data) | | about 1 | 3.63 | about 8 | yes | yes |

- **Route 1 assumes three things:**
  - The lean build drops 23 % of executed code. That is a source-map estimate.
  - Native `Intl` removes the 1.3 MiB of tz data from live data.
  - The live data of a lean build is the same as the stock app's, less the tz data. `HassElement` still builds the whole hass model.
- **What every real-frontend route also needs:**
  - all walls in section 7 except the eager/lazy choice;
  - the stream bound raised;
  - `js_heap` and the JS budget lifted for the HA origin.
- **What 24 MiB would allow:** routes 1 and 2 across the whole live-data range, and route 3 if live data is close to Chrome's. Route 4 does not fit at any ceiling the P4 can give: 25.6 MiB of PSRAM is the total after framebuffers, network and IDF (docs/m1/heap.md).

## 10. Recommendation

1. **Ship HA-lite (PR #84) as the Home Assistant route now.** It fits at about 8 MiB and needs none of the walls.
2. **Do not start the walls for the real frontend yet.** Route 1 is the only one that can fit 18 MiB, and only if HA's live data in QuickJS is near Chrome's figure. The engine work behind it is large: shadow DOM, custom elements, modules, `Intl`, the lazy fork, the bytecode cache, SVG paths and observers, together about 4–6 months. Live data, the one unknown, decides whether any of that pays off.
3. **Next step: one spike to pin live data** (proposed node `js-ha-real-lean-spike`, host, 1–2 weeks):
   - build a Cast-style entrypoint from HA's source (Apache-2.0) with a stubbed English-only `Intl`;
   - run it in the M0 harness with the `detail` fix and Chrome-derived fixtures;
   - measure code (eager and executed-only) and live data at 32-bit, against the 125-entity demo and a 500-entity fixture.

   **Go** if code plus live data is at most about 10 MiB at 125 entities (route 1 then fits 18 MiB with a one-screen strip cache). **No-go** otherwise, unless the owner raises the ceiling to 24 MiB.
4. **If go, the order** (each a node):
   1. the bytecode cache on SD;
   2. modules over a local chunk store;
   3. custom elements and `ElementInternals`;
   4. shadow DOM in the engine;
   5. native `Intl`;
   6. SVG paths;
   7. `ResizeObserver` and `MutationObserver`;
   8. the lazy fork last, since it only changes RAM, not behaviour.

## Rerun

On the host, against a test instance only. The frontend and outputs stay in a scratch directory (`<s>`), and acorn 8.15 and acorn-walk 8.3.4 are installed there.

```sh
docker run -d --name eb-ha -p 18123:8123 -v <s>/config:/config ghcr.io/home-assistant/home-assistant@sha256:24e541dd...   # configuration.yaml: default_config:, demo:
# onboard a test user (POST /api/onboarding/users, /auth/token), save the token reply as <s>/tok.json
docker cp eb-ha:/usr/local/lib/python3.14/site-packages/hass_frontend <s>/fe/
chrome --headless=new --lang=en-US --remote-debugging-port=9333 --user-data-dir=<s>/prof about:blank
node tools/js-spike/ha/measure.mjs 9333 http://127.0.0.1:18123/ <s>/out <s>/tok.json 25000 "click:Lights"
node tools/js-spike/ha/cov.mjs <s>/out/exec.json <s>/out/cov-render.json <s>/out/cov-toggle.json
node tools/js-spike/ha/attrib.mjs <s>/out/exec.json <s>/fe/hass_frontend
node --max-old-space-size=8000 tools/js-spike/ha/heap.mjs <s>/out/render.heapsnapshot
node tools/js-spike/ha/stub.mjs <s>/out/exec.json <s>/fe/hass_frontend <s>/stubbed            # writes list.txt
cargo build --release -p js-spike --example ha_real --example ha_gate --target wasm32-wasip1
node tools/js-spike/ha/wasi.mjs ha_real.wasm <s>/stubbed code /d /d/list.txt                   # and on <s>/fe/hass_frontend with the same list
python -I tools/js-spike/ha/mk_fixtures_cdp.py <s>/fe/hass_frontend <s>/out/ws-frames.json <s>/fe/hass_frontend/fx.json
node tools/js-spike/ha/wasi.mjs ha_gate.wasm <s>/fe/hass_frontend run /d /d/index-trace.html /d/fx.json   # copy index-trace.html there first
docker rm -f eb-ha
```

On Windows' Git Bash, set `MSYS_NO_PATHCONV=1` so `/d` reaches WASI unchanged. `ha_gate.rs`, `chunks.mjs`, `index-eb.html`, `mk_fixtures.py`, `wasi.mjs` and `ws_call.py` are unchanged copies from `ha-design`.

## Time

Date: 2026-12-03. Same frontend, same method as above, now for time: start-up, one state push and one toggle tap in the M0 harness (stub DOM in JS, fixtures from Chrome's frames, regenerated from a fresh `eb-ha` demo instance, removed afterwards with its image; the onboarding steps `core_config`, `analytics` and `integration` must be completed first, or Chrome records the onboarding page). Everything here is an **estimate**: host instructions from callgrind in an `eb-time` container (x86_64, release, valgrind 3.19), converted to the P4 with the factors of [p4-speed-estimate.md](../m1/p4-speed-estimate.md) (400 MHz, IPC 1.0–0.5, scalar). H1 stays the gate.

**Conversion.** The P4 estimates are a cold compile of 104 400 B at 87.5 M instructions (838 per byte) and a stripped-bytecode load of 134 087 B at 6.1 M (45 per byte) ([quickjs-emulated.md](quickjs-emulated.md)). On the same QuickJS build the host spends 504–528 instructions per source byte to compile this frontend and 29 per byte to load its bytecode, so one factor fits both: **P4 instructions = 1.6 x host x86_64 instructions** (1.59–1.66 compile, 1.55 load). It is applied to the run, push and tap counts as well, which is an assumption (nothing in QEMU confirms it for JS run time). Time = instructions / 400 MHz / IPC.

### What was measured

- **Pages:** `/` (Overview, 116 chunks) and `/light` (the Lights panel, 130 chunks; its six tiles include `light.bed_light`). Both are started from the Chrome-derived fixtures, `index-time.html` (the `detail` fix, no tracing) and run 10 s of virtual time after `DOMContentLoaded`.
- **Start-up:** from the first page script to the end of that event loop. Compile is the sum of `Module::declare` over the two entry scripts and every chunk the page `import()`s (callgrind: inclusive `JS_Eval`); run is the rest (top levels, rendering, timers). The harness loads chunks dynamically, so compile happens inside the loop.
- **Push:** a `subscribe_entities` change `{"c":{"light.bed_light":{"+":{"s":"off",...}}}}` delivered on the page's socket, then 3 s of virtual time. Checked in the DOM: on `/light` the bed light's `ha-card` loses its `active` class; on `/` the page's element/text hash changes (910 elements). The tile's own text did not change in the stub ("71%" stayed), so the check is the card class, not the label.
- **Toggle tap:** the `action` event (`{action:"tap"}`) on the bed light's `ha-tile-icon`, which is what HA's action handler fires once it has resolved a click, then 3 s of virtual time. HA's own handler picks the icon by hit-testing, which needs layout the stub lacks, so the pointer events themselves are not replayed. The page sends `call_service light turn_on` (it was off after the push). The host's reply is not in the fixtures, so the state stays off.
- **GCs:** `Counter::gc_count()` (QuickJS's threshold resets, unlimited heap so QuickJS paces itself).
- **Not measured:** layout and paint (those are the engine's, see p4-speed-estimate.md). The stub DOM is JS, so these run/push/tap counts include its work; J2's native DOM moves that into Rust, so they overstate the JS side by an unknown share.

### Results

Host wall: native Windows x86_64 release, 3–5 runs, no profiler. Host instructions: callgrind, one run (deterministic). P4 time: instructions x 1.6 / 400 MHz at IPC 1.0 and 0.5.

| | host instr | P4 instr | P4 time (IPC 1.0–0.5) | host wall | GCs | budget |
|---|---|---|---|---|---|---|
| **Overview start-up** | 6.18 G | 9.9 G | **24.7–49.4 s** | 2.1–2.2 s | 5 | 5 s per page load |
| of which compile (5.0 MB source) | 2.64 G | 4.2 G | 10.6–21.1 s | 0.81–0.92 s | | |
| of which run and render | 3.54 G | 5.7 G | 14.1–28.3 s | 1.15–1.37 s | | |
| **Overview start-up, bytecode cache** | 3.73 G | 6.0 G | **14.9–29.8 s** | | 5 | 5 s per page load |
| of which bytecode load (6.06 MiB) | 0.19 G | 0.30 G | 0.75–1.5 s | 0.09 s | | |
| **Lights start-up** | 4.63 G | 7.4 G | **18.5–37.1 s** | 1.8–2.1 s | 5 | 5 s per page load |
| of which compile (5.1 MB source) | 2.58 G | 4.1 G | 10.3–20.6 s | 0.92–1.15 s | | |
| of which run and render | 2.06 G | 3.3 G | 8.2–16.5 s | 0.91–0.95 s | | |
| **Lights start-up, bytecode cache** | 2.25 G | 3.6 G | **9.0–18.0 s** | | 5 | 5 s per page load |
| **Push, Overview** (lights-on count and cards update) | 49.8 M | 80 M | **0.20–0.40 s** | 15–22 ms | 0 | 200 ms per callback, 30 ms per tick |
| **Push, Lights** (bed light tile) | 19.4 M | 31 M | **78–155 ms** | 8–15 ms | 0 | 200 ms per callback, 30 ms per tick |
| **Toggle tap handler** (Lights) | 2.26 M | 3.6 M | **9–18 ms** | 0.9–1.4 ms | 0 | 200 ms per callback, 30 ms per tick |

- **Bytecode cache:** `ha_time cache` compiles the 134 chunks of both pages (5.12 MB of source) to stripped bytecode (6.06 MiB, 1.24x the source) and loads them into a fresh runtime. The cached start-up is the uncached one minus the compile, plus that load; the run part is unchanged (the loaded functions still run the same). The load was measured for all 134 chunks, a few more than either page uses, so it is slightly high.
- **GCs:** start-up runs 5 collections, `JS_RunGC` is 75 M host instructions of the 6.2 G (1.2 %; about 15 M host, 24 M P4, 60–120 ms each on the P4). A push or tap ran none at this heap size; one would add that 60–120 ms. A cached start-up allocates less (no parser temporaries), so its count is at most 5.
- **Per script and per callback:** the 2 s per script budget includes the compile of the entry script. `app.js` is 618 KB: its compile alone is 0.52 G P4 instructions (1.3–2.6 s), and its top level (0.27 s on the host) adds on the order of another 1 G, so it is past 2 s at IPC 0.5 and likely at 1.0. The chunks arrive through `import()` in microtasks and timers, each within the 200 ms callback budget: a chunk over 48 KB compiles in more than 200 ms at IPC 0.5, over 95 KB at IPC 1.0. The two pages load 17 and 9 chunks that large (the largest 450, 358, 305 and 245 KB). Cached, a chunk costs 45 instructions per byte, so even 450 KB loads in 51 ms at IPC 0.5.

### Verdict

**Start-up does not fit J2's budgets, with or without a bytecode cache.** Compiling alone is 10–21 s on the P4 (2–4x the 5 s page budget); the cache removes it and leaves 9–30 s of running the top levels and rendering, still 2–6x the budget at IPC 1.0 and worse at 0.5. Cached start-up is about half of uncached on the Lights panel and 60 % on the Overview, because run time is more than half of the total. A push (78–400 ms) is within the 200 ms callback budget on the Lights panel at both IPCs and past it for the Overview at IPC 0.5, and it overruns the 30 ms tick on both, so it would stall flings and band prefetch for that long (the tick only stops starting new tasks; it does not preempt one). The toggle tap (9–18 ms) fits both. So interaction on an already running page is workable; loading the page is not, by an order of magnitude. This agrees with the memory result (section 10): the full frontend does not fit; a lean build or a different route is needed, and the cost to cut is run time as much as compile time.

### Rerun

Needs the `<s>/fe/hass_frontend` and fixtures of [Rerun](#rerun) (also finish onboarding with `POST /api/onboarding/{core_config,analytics,integration}`), `index-time.html` copied next to the chunks, and `sed 's|8123/"|8123/light"|'` on `fx.json` for the Lights page.

```sh
cargo run --release -p js-spike --example ha_time -- <s>/fe/hass_frontend index-time.html fx.json 5          # wall, GCs, checks (fx-light.json: with the tap)
cargo run --release -p js-spike --example ha_time -- cache <s>/fe/hass_frontend list.txt                     # bytecode cache
# instructions: build in a Linux container and cut at the phase functions
valgrind --tool=callgrind --callgrind-out-file=ov.%p --dump-before=eb_mark_scripts --dump-before=eb_mark_render \
  --dump-before=eb_mark_push --dump-before=eb_mark_tap --dump-before=eb_mark_done ha_time <dir> index-time.html fx.json 1
callgrind_annotate --inclusive=yes ov.<pid>.2 | grep ' JS_Eval '    # dump 2 = start-up, 4 = push (6 = tap on /light)
```

The harness gained `run_with` and `Scenario` (`crates/embedded-browser-js/src/harness.rs`) and four control functions in `stub_dom.js` (`wsPush`, `findTap`, `tapAction`, `evalCheck`); `run` is unchanged. Not done: P4 QEMU (the harness needs the 32-bit device build and the 5 MB of chunks in flash), and a run on the J2 host with native DOM, which would show how much of run/push/tap is the stub.
