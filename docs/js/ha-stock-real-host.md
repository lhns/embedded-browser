# Home Assistant's stock frontend in our browser on the host

The gate measurement after modules, custom elements and the shadow shim, and lazy function bodies landed (docs/js/j2-design.md sections 18 and 19, [lazy-functions.md](lazy-functions.md), ADR 0018). Until now HA's frontend had only run in the M0 harness, with a stub DOM in JS and Chrome-derived fixtures ([home-assistant-real.md](home-assistant-real.md)). Here it runs unmodified in our real browser: the simulator with the QuickJS host and all four features, against a live test instance, with HA's own login page. Date: 2026-12-03.

**Test instance:** a fresh `eb-ha` container from HA 2026.11.3, the same image as before (`sha256:24e541ddae58…be847`). It has `default_config:` and `demo:` (125 entities). Onboarding was finished as the Time section of home-assistant-real.md describes: user, `core_config`, `analytics`, `integration`. The container and its image were removed afterwards. No real install was contacted, and no token or HA code is committed. Nothing in the browser knows about HA: the panel opens the URL.

**Units:** MB means MiB, as in the rest of the repo. "32-bit" is an i686 Linux build of the simulator, run in a container next to `eb-ha` (4-byte pointers; unlike riscv32 and wasm32, i686 aligns `u64` to 4). "64-bit" is the native Windows x86_64 release build.

## Short answer

- **It renders.** HA's login page renders and works: typing, the checkbox and the "Log in" button. Then the app comes up: sidebar, toolbar, banner, and the whole Overview dashboard.
  - The DOM matches the stub harness and Chrome: 26 `hui-card`, 10 summary cards, 3 area cards, 3 tile cards, 40 icons, and 125 states in `hass`.
  - The layout is wrong. Slots are not distributed (the shim's documented limit), so card contents sit outside their cards. Icons are blank because SVG is off. The cards start about 1 000 px down the page.
  - PNGs: [first screen](ha-stock-real-host-overview.png), [scrolled to the cards](ha-stock-real-host-cards.png).
- **Memory at rest, Overview, 32-bit:**
  - JS heap 46.0 MB, of which 7.0 MB is the lazy blobs;
  - engine and page 6.5 MB, for 4 591 nodes;
  - strip cache 2.4 MB;
  - **total 54.9 MB**, peak 55.2 MB.

  The stub harness measured 38.9 MB of JS heap at rest. That figure carried its JS stub DOM and 5.3 MB of fixtures, which suggested about 15 MB more of HA's own JS state. The census below traces it: 9.55 MB is HA's `Intl` time-zone table, and the stub held less of its own share than assumed (see [Capped fit and heap census](#capped-fit-and-heap-census)).
- **Time on the host, 64-bit:**
  - start-up 3.9–5.5 s of work, of which 1.1–1.4 s compile;
  - a state push 35–39 ms;
  - the toggle handler 2–9 ms, then 32–76 ms to render the reply.

  On the P4 by the docs' factor that is about 45–125 s, 0.4–0.9 s, and 25–210 ms plus 0.4–1.7 s.
- **Verdict: it does not fit the P4, also under a cap.** The figures above are an uncapped upper bound (eviction and pacing never ran). Under a cap, with both live, the smallest `page_heap` that loads the Overview and survives a push and a tap is **57 MB**, and the page then measures **53.3 MB at rest and 54.7 MB at peak** at 32-bit: 29–31 MB over the 24 MB working figure. Of that, **9.6 MB is the `Intl` polyfill's time-zone table**, which also explains the gap to the stub harness. See [Capped fit and heap census](#capped-fit-and-heap-census).
  - Even with the blobs moved to flash or SD, the gap is 24 MB.
  - The JS heap alone is about twice the budget.
  - Start-up is 9–25× past J2's 5 s load budget.
  - The real host is worse than the stub-DOM estimates on memory, not better.
- **Gaps fixed here (general, none HA-specific):** 13, listed [below](#gaps-fixed). The most important are:
  - a bug: `ElementInternals.states` and `element.style` shared a key, so `style` returned the state set;
  - the WebSocket queue cap of 64 KB, which closed HA's socket at its 155 KB start-up frame;
  - unhandled promise rejections, which were never logged.
- **Not fixed (big):** Shadow DOM slots and scoping in the engine (4–8 weeks, ADR 0017), SVG paths (about 1 week), and the memory itself (no single lever; see [Fit](#fit-on-the-p4)).
- **User agent (since decided on `main`):** with the old default `navigator.userAgent`, HA served its legacy ES5 build, which stops in `core.js` on the launch screen. The stock frontend needs a Chrome-like UA string. These runs set one with the simulator's `--user-agent`; the default `Config::user_agent` is now Chrome-like as well (see [User agent](#user-agent)).

## Method

**The browser:** `embedded-browser-sim --headless --js` (new, sim feature `js-lazy-functions`). It runs the core and `QuickJsHost` with:
- `js-modules`;
- `js-web-components` (custom elements, traversal and the shadow shim);
- `js-lazy-functions`.

That is the P4 `js` image's set plus the web-component features. The P4 image does not turn those on yet.

**Measurement-only configuration.** These are command-line flags. No default changed.

| setting | default (P4) | here | what the default does to HA |
|---|---|---|---|
| `script_bytes` | 512 KB | 4 MB | `app.js` is 618 KB and is refused |
| `js_heap` | 1.5 MB | 200 MB | not needed: it caps only the document's own scripts (`core.js`, `app.js` and inline), not the modules the host fetches; the capped runs below keep the 1.5 MB default |
| `page_heap` | 9 MB | 400 MB | the shared budget refuses the JS heap |
| `subresources`, `subresource_bytes`, `dom_nodes` | 128, 512 KB, 20 000 | 2 000, 8 MB, 200 000 | raised so no cap could interfere (not individually tested) |
| `load_ms`, `script_ms`, `callback_ms`, `interrupts` | 5 s, 2 s, 200 ms, 3 | 600 s, 60 s, 60 s, 1 000 | start-up runs far past 5 s (Time) |
| `stream_queue` (new option) | 64 KB | 4 MB | the WebSocket closes with 1009 at HA's 155 KB coalesced frame. HA then shows "Unable to connect" and retries in a loop |
| JS `stack` | 256 KB | 1 MB | `Maximum call stack size exceeded` while the Overview's chunks load (webpack's require chain), and the page stops at 1 217 nodes. 512 KB is enough on this build. Untested on the P4, where frames are smaller (GCC, riscv32) |
| user agent (`--user-agent`, sets `Config::user_agent`: the `User-Agent` header and `navigator.userAgent`) | then `Mozilla/5.0 (compatible; embedded-browser/0.0.0)`; now Chrome-like | `Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36` | with the old default HA's `isModern` test failed, and the ES5 build loaded and stopped (see [User agent](#user-agent)) |

**Login.** The Overview ran from a store holding the frontend's own saved tokens. The first run logged in through HA's login page in the browser, steps `--type`, `--tap`, `--type`, `--tap` on "keep me logged in", `--tap` on "Log in", with the keyboard off so the button is on screen. The harness seed (`--seed-storage`) was built but not needed.

**Measures:**
- `--stats` after each step:
  - the process heap by a counting global allocator (current, and peak since the last line);
  - the JS heap by the engine's count, lazy blobs included and shown apart;
  - the strip cache;
  - the core's page counts;
  - the time spent inside the browser's calls ("work": ticks over 1 ms).
- `--trace` prints each tick over 1 ms with the wall clock, to place a push.
- `--heap-report` collects, then prints QuickJS's own breakdown.
- **Engine and page** is the process heap minus the JS heap, the strip cache and the simulator's 1.17 MB framebuffer. It includes about 0.4 MB the blank page also holds (engine and sim fixed).

**Scenarios** (as in the Time section of home-assistant-real.md):
- **Overview (`/`):** load, then 25 s on the host (150 s at 32-bit, which runs about 10× slower in its container).
- **Push:** `light.bed_light` toggled through HA's REST API from outside; the page gets `subscribe_entities` changes on its socket.
- **Toggle:** on `/light`, the same `action` event (`{action: "tap"}`) on the bed light's `ha-tile-icon` that the harness fired. The page sends `call_service` and the light's state flips (checked in `hass.states` before and after).
- **Real tap:** a touch on the Living Room tile (hit-tested by the engine).

**Host time:** 3 runs each, on a machine shared with other builds. One Overview start-up at 16 s under load is left out of the ranges.

## What renders

| | stub harness (home-assistant-real.md) | real host, 32-bit and 64-bit |
|---|---|---|
| Overview: `hui-card` / summary / area / tile cards | 26 / 10 / 3 / 3 | **26 / 10 / 3 / 3** |
| Overview elements | 1 211 (with shadow trees) | 1 523 in the document (shim containers and shim styles included) |
| page nodes (core's count) | — | 4 591: 544 boxes, 430 inline, 2 082 hidden (head, `display: none`, comments), 1 484 whitespace text, 51 text |
| icons (`ha-svg-icon` > `svg` > `path`) | 40 | 40, **blank** (SVG paint is off) |
| Lights panel | 6 tiles | 6 `hui-tile-card`; 704 elements, 2 178 nodes |
| `hass.states` | 125 | 125 |

- **First screen** ([PNG](ha-stock-real-host-overview.png)):
  - the toolbar's action buttons render as overlapping labels ("Add device", "Create automation", ...);
  - the sidebar items are 90 px apart, their icons blank;
  - the "Welcome to the new overview dashboard" banner shows.
  - The dashboard itself starts at about y = 1 130 px: the panel's content area takes a full screen first. The cause is not traced; it is likely the drawer layout with undistributed slots.
- **Cards** ([PNG](ha-stock-real-host-cards.png)): the "Summaries" and "Areas" sections lay out in a grid of empty card frames. The card text ("Maintenance", "Living Room", "Kitchen", ...) renders below the frames instead of inside: the light children of `ha-card` and the tiles are not slotted, so they follow the shadow content (j2-design section 18, the shim's limits).
- **Login page:** "Welcome home!", both text fields, the checkbox, the "Log in" button and the language picker. The button's label sits under the button (slot). **The password showed in clear text:** the engine does not mask `type=password` at all (also on a plain page). That is a general engine gap.
- **Errors logged on the Overview after the fixes:**
  - `indexedDB is not defined` (HA's cache; it carries on);
  - `Worker is not defined` (the markdown card's renderer);
  - the stubs' first-use lines: `MutationObserver`, `ResizeObserver`, `matchMedia`, `getComputedStyle`, `scrollTo`, `Element.animate`, `validationMessage`.

  On `/light` after a real tap there were no other errors.

## Memory

At rest is after the scenario, by the host's own periodic collections; `--heap-report` collects again and agrees within 0.1 MB. Peak is the highest value during start-up.

| | **32-bit** | 64-bit | stub harness, 32-bit, lazy (lazy-functions.md) |
|---|---|---|---|
| **Overview: JS heap at rest (peak)** | **46.04 MB (46.31)** | 66.11 MB (66.51) | 38.90 MB (40.17) |
| of which lazy blobs | 7.00 | 7.00 | 7.29 |
| of which stub DOM and fixtures | — | — | about 7.6 (2.3 + 5.28) |
| engine and page | 6.45 | 8.55 | — (home-assistant-real.md estimated 3.62 from Chrome's census and ledger weights) |
| strip cache | 2.38 | 2.38 | — |
| **process heap at rest (peak)** | **56.04 MB (56.32)** | 78.2 MB (79.0) | — |
| **Lights: JS heap at rest (peak, incl. a push and a toggle)** | **43.58 MB (43.86)** | 62.53 MB (62.94) | 35.07 MB (35.66) |
| of which lazy blobs | 6.83 | 6.83 | 7.12 |
| engine and page | 4.00 | 5.4 | — |
| process heap at rest | 51.13 MB | 71.5 MB | — |
| a push and a toggle on Lights | +0.3 MB transient, 0 at rest | | |

**What the JS heap holds** (64-bit, Overview, `--heap-report` after a collection):

| item | value |
|---|---|
| QuickJS `malloc` | 58.0 MB, plus the 7.0 MB of blobs |
| objects | 215 247 (14.8 MB) |
| properties | 459 379 (7.8 MB) |
| arrays | 111 211, 110 057 of them fast, with 510 540 elements |
| strings | 54 492 (4.7 MB) |
| atoms | 53 210 (3.6 MB) |
| functions | 19 194 (3.8 MB, of which bytecode 1.2 MB: the lazy bodies work) |
| shapes | 7 690 (1.6 MB) |
| node wrappers | 2 885, with 1 107 listeners and 100 detached roots kept |

- **Against the stub harness:** the harness's 38.9 MB at rest held its JS stub DOM (about 2.3 MB of nodes) and 5.28 MB of fixtures, so HA's own share was about 31 MB. The real host holds 46.0 MB with a native DOM, about 15 MB more. The census below corrects this: at rest the stub held about 3.3 MB of its own, not 7.6, and the real gap is mostly the `Intl` time-zone table (9.55 MB).
- The blobs are the same and the functions read are similar, so the difference is data: objects, arrays and strings.
- The 111 000 arrays are mostly HA's `Intl` time-zone table: 89 268 four-element arrays, 9.55 MB at 32-bit ([census](#census-real-host-against-the-stub-harness-32-bit-at-rest-every-idle-body-evicted-after-a-gc)).
- **32-bit against 64-bit:** the JS heap is 0.70× (QuickJS's 8-byte against 16-byte `JSValue`), and the engine and page 0.75×. Both are close to what the docs saw (code 0.83×, engine 0.75–0.8×).

## Time

Host time is the 64-bit build's work (ticks and input calls), wall clock. The P4 estimate uses the factor of home-assistant-real.md's Time section:
- that frontend's stub start-up is 6.18 G x86_64 instructions in 2.1–2.2 s of host wall time on this machine, so about 2.9 G per second;
- P4 instructions are 1.6 × host instructions;
- the P4 runs at 400 MHz with IPC 1.0–0.5.

So **P4 time ≈ host time × 11.5 (IPC 1.0) to × 23 (IPC 0.5)**. The factor was fitted on JS. Here the host time also holds the engine's style, layout and raster, whose P4 cost p4-speed-estimate.md measures separately and which is relatively higher on the P4 (raster dominates there). Read these as order of magnitude.

| | host (this run) | stub harness host (home-assistant-real.md) | P4 estimate (IPC 1.0–0.5) |
|---|---|---|---|
| **Overview start-up** (load to settled) | **3.9–5.5 s** of work | 2.1–2.2 s | **45–126 s** |
| of which compile | 1.1–1.4 s | 0.81–0.92 s | 13–32 s |
| Lights start-up | 3.5–4.4 s | 1.8–2.1 s | 40–100 s |
| **Push, Overview** (`light.bed_light` changed) | **35–39 ms**, one tick, then a few ticks of 1–11 ms within 2 s | 15–22 ms | **0.40–0.90 s** |
| **Toggle handler** (Lights, `action` on the tile icon) | **2–9 ms** to `call_service` (the tick that ran the dispatch, the `--eval` script's compile included) | 0.9–1.4 ms | **25–210 ms** |
| the reply (state push and render) | 32–76 ms, then 15–20 ticks of 3–9 ms over 200 ms (ripple and state transitions) | — | 0.37–1.75 s, plus 1–2 s of transitions |
| real tap on a tile (engine hit test) | 0.5–0.9 s: HA's tile tap opens the more-info dialog and imports its chunks | — | 6–21 s |
| GCs in start-up | 5 (64-bit), 4 (32-bit) | 5 | |

- **The real host is about 2× the harness on start-up.** The harness timed JS only. Here start-up also restyles and lays out 4 591 nodes many times while Lit renders, and rasterizes the strips.
- **Push and toggle are 2–6× the harness**, for the same reason: each push restyles and lays out the page.
- **The real tap did not toggle the light.** The engine's hit test lands in the tile; HA's handlers on the icon and on the card both see the event (no retargeting, no `composedPath` in the shim), and the card's more-info action won. Firing `action` on the icon itself toggles, as in the harness.
- **At 32-bit** the same scenarios took 23–46 s of work in the i686 container: it runs about 10× slower than native, which says nothing about the P4. So time is from the 64-bit build.

## Fit on the P4

PSRAM is 32 MB. The usable ceiling is not known yet; the working figure is 24 MB for engine, page, JS and strips (home-assistant-real.md used 18 and 24).

| 32-bit, at rest | Overview | Lights |
|---|---|---|
| JS heap | 46.04 | 43.58 |
| engine and page | 6.45 | 4.00 |
| strip cache | 2.38 | 2.38 |
| **total** | **54.9 MB** (peak 55.2) | **50.0 MB** |
| **gap to 24 MB** | **31 MB (2.3×)** | **26 MB** |
| total with the blobs on flash or SD (`js-lazy-store-sd`) | 47.9 MB, gap 24 MB | 43.1 MB, gap 19 MB |

- **Against home-assistant-real.md's routes:**
  - Route 3 (stock frontend, lazy fork, bytecode cache) was estimated at 21.6–28.1 MB. Measured, it is 54.9 MB.
  - Route 1, the lean build, saves code (about 23 % of executed code) and the tz data, but keeps the hass model, which is where the excess is. It cannot close a 24–31 MB gap either.
- **Time does not fit either.** Start-up is 45–126 s on the P4 estimate, against J2's 5 s load budget. A push is 0.4–0.9 s, past the 200 ms callback budget.
- **Uncapped, the stock frontend is past the P4** in memory and in time, by a factor of 2 or more, with every engine wall still open. Shadow DOM in the engine will change the page (fewer shim nodes, real slots) but not the JS heap. With native `Intl` and the other levers measured later the page comes to about 25–26 MB at rest on the device, against 24 MB ([below](#allocator-intl-entities-and-time-can-it-reach-about-30-mb)).

## Gaps fixed

All general web platform, each covered by a test in `host/tests/gaps.rs`; no HA names anywhere.

| gap | what it broke on HA | fix |
|---|---|---|
| **`internals.states` and `element.style` shared the wrapper's `st` key** (bug) | once a component touched `states` (webawesome does), `this.style` returned the state set: `style.setProperty` "not a function" across the app | states use their own key |
| **stream queue fixed at 64 KB** | HA's 155 KB coalesced start-up frame closed the socket (1009): "Unable to connect" | `HostOptions::stream_queue` (default 64 KB, unchanged); the close is logged |
| **unhandled promise rejections were silent** | every async failure (most of HA's) vanished | QuickJS's rejection tracker. Logged as `js: unhandled rejection ...` after the jobs that could still handle it; plain objects as JSON. Uncaught errors now carry their first stack frames too |
| `crypto` missing | the login redirect (`crypto.getRandomValues` for the OAuth state) | `crypto.getRandomValues` (any integer typed array, 64 KB cap) and `randomUUID`, filled from the OS's entropy on every call (`getrandom`; `esp_fill_random` on the boards). No `crypto.subtle` (HA falls back to no PKCE) |
| `style.setProperty`, `getPropertyValue`, `removeProperty` | custom properties (`--direction`, sizes) everywhere | the style view's methods, custom properties included |
| `replaceWith` | Lit's SVG templates | `Node.replaceWith` |
| `compareDocumentPosition` and `Node.DOCUMENT_POSITION_*` | list items sorted in DOM order | tree-order comparison; nodes in different trees are disconnected, ordered by handle |
| input `type`, `required`, `readOnly`, `placeholder`, `autocomplete` read-only or missing | `Object.assign(input, {type, required})` threw in strict mode | setters (reflected attributes) |
| `HTMLSlotElement`, `assignedNodes`, `assignedElements` | popups and animations that read their slot | the light children the slot would get (`slot` attribute, text to the default slot; `flatten` falls back to the slot's children). Not distributed: they still render after the shadow content |
| `HTMLDialogElement` (`show`, `showModal`, `close`, `open`) | the more-info dialog | the `open` attribute and a `close` event; no top layer or modality |
| `Window` | `x instanceof Window` (scroll targets) | a non-constructible `Window` whose `instanceof` is true for the global only |
| `getClientRects` | a scroll lock's visibility check | the border box, empty for a zero-size box |
| `scrollTo`, `scrollBy` | a view's scroll restore threw | logged stubs |

**Measurement-only, in the simulator** (sim feature `js`/`js-lazy-functions`, off by default):
- `--js`, `--limit`, `--js-option`, `--user-agent`;
- `--wait`, `--eval`, `--seed-storage`;
- `--stats`, `--trace`, `--heap-report`, `--log`.

The host side gained a public, doc-hidden call, `QuickJsHost::queue_eval` (was test-only); the user agent is `Config::user_agent` (from `main`), plus `memory_report` (host builds only) and `local_storage_entry`.

## User agent

HA's page decides between its modern and its ES5 build by `navigator.userAgent` (a Chrome, Firefox, Safari, Edge or Samsung version test, plus `Array.prototype.findLast`).
- **The old default (`compatible; embedded-browser`) did not match.** The ES5 build loaded: `core` 158 KB and `app` 713 KB of transpiled code.
- It stopped at once with `TypeError: not a function` in `core.js`, and the page stayed on the launch screen (58 nodes).
- The modern build needs a UA string with, for example, `Chrome/140`.

Which UA the browser sends is a general web-compatibility choice that affects every site that sniffs. It was decided on `main`: one `Config::user_agent`, Chrome-like by default, sent as the `User-Agent` header and as `navigator.userAgent`. The runs here set Chrome 140's string with `--user-agent`.

## Remaining gaps

| gap | effect on HA | estimate |
|---|---|---|
| Shadow DOM in the engine: slots, scoping, retargeting, `composedPath` (ADR 0017) | card contents outside the cards; labels under buttons; the tap reaches the card instead of the icon; probably the empty first screen | 4–8 weeks (home-assistant-real.md wall (a)) |
| SVG paths | 40 blank icons | about 1 week |
| the JS heap | 44.5 MB at 32-bit at the minimal cap | traced ([census](#capped-fit-and-heap-census)): native `Intl` removes 9.55 MB, blobs on SD 7.0 MB; together still 12 MB over |
| start-up time | 45–126 s on the P4 estimate | bytecode cache (1–2 weeks) saves the compile only (13–32 s) |
| password masking | `type=password` shows its text (every site) | days, in the engine (Blitz fork) |
| user agent | the old default UA got the broken ES5 build | done on `main` (`Config::user_agent`, Chrome-like) |
| `Worker` | the markdown card | weeks; not needed for the dashboard |
| `indexedDB` | HA's caches; it carries on without | weeks; not needed |
| `MutationObserver`, `ResizeObserver` | stubs; the dashboard rendered without them | about 1 week each (home-assistant-real.md) |
| JS stack | 256 KB overflowed on the host build; 512 KB was enough | measure on the P4 (QEMU) with the module graph; days |

## Proposed roadmap nodes

Not added to the tree here; for the owner or the coordinator.

1. **`js-ha-real-heap-census`** (host, days): done in [Capped fit and heap census](#capped-fit-and-heap-census): the gap is HA's `Intl` time-zone table and the stub's own share.
2. **`js-decide-user-agent`** (owner): decided on `main`, `Config::user_agent`.
3. **`eng-password-masking`** (engine, days): mask `type=password` inputs.
4. **`js-p4-stack-ha`** (P4, QEMU): the JS stack HA's chunk graph needs on the device.
5. **This gate itself** (no node existed for it): done with this doc. Outcome: renders with the shim; uncapped upper bound 54.9 MB against 24 MB at 32-bit, start-up 45–126 s (capped fit below).

## Open

1. ~~Why the real host's JS heap is about 15 MB above the harness.~~ Answered in [Capped fit and heap census](#capped-fit-and-heap-census).
2. The first screen's empty content area: traced only as far as "the dashboard starts 1 000 px down".
3. P4 time is an estimate from host time with one factor. The P4 run (QEMU) needs the whole frontend in flash.


## Rerun

On the host, against a test instance only. `<s>` is a scratch directory.

```sh
docker run -d --name eb-ha -p 127.0.0.1:18123:8123 -v <s>/config:/config ghcr.io/home-assistant/home-assistant:2026.11.3   # configuration.yaml: default_config:, demo:
# onboarding: POST /api/onboarding/users, /auth/token, then /api/onboarding/{core_config,analytics,integration}
cargo build --release -p embedded-browser-sim --features js-lazy-functions
UA="Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36"
SIM="target/release/embedded-browser-sim --js --log --stats --no-keyboard --user-agent $UA --cache-dir <s>/c \
  --limit page_heap=400M --limit js_heap=200M --limit script_bytes=4M --limit subresources=2000 \
  --limit dom_nodes=200000 --limit subresource_bytes=8M --js-option load_ms=600000 --js-option script_ms=60000 \
  --js-option callback_ms=60000 --js-option interrupts=1000 --js-option stream_queue=4194304 --js-option stack=1048576"
# log in once through HA's page (the store keeps the tokens):
$SIM --headless http://127.0.0.1:18123/ --out login.png --wait 8000 --type test --tap 500,318 --type <password> \
  --tap 355,387 --tap 528,457 --wait 30000
# Overview, with a push from outside during the last wait (REST light/toggle) and --trace to place it:
$SIM --headless http://127.0.0.1:18123/ --out ov.png --trace --heap-report --wait 25000 --wait 15000
# Lights, the toggle as the harness fired it (an --eval file dispatching `action` on the tile icon):
$SIM --headless http://127.0.0.1:18123/light --out lt.png --trace --wait 20000 --eval tap.js --wait 4000
docker rm -f eb-ha
```

32-bit: the same build for `i686-unknown-linux-gnu` in `rust:1-slim-bookworm` (`gcc-multilib`, `python3`), run in `debian:bookworm-slim` (`libc6-i386`, `lib32gcc-s1`) with `--network container:eb-ha` against `http://127.0.0.1:8123/`. Log in there once the same way, since tokens belong to their origin.

## Capped fit and heap census

Date: 2026-12-03. A fresh `eb-ha` container from the same image (`sha256:24e541ddae5818bf8eb27898b9ba00d0c344a655aa5097e9e9bd4b19356be847`, HA 2026.11.3, `default_config:` and `demo:`, 125 entities), removed afterwards with its image. No real install was contacted.

### Short answer

- **Smallest working cap: `page_heap` = 57 MB at 32-bit.** It is the meter's budget: the core gives the JS heap what the page's ledger and reserves leave, here a meter limit of 49.7 MB at the Overview at rest.
- **The measured page at that cap:** 53.3 MB at rest, after a forced eviction of every idle body and a full GC; 53.6 MB peak during load; 54.7 MB peak with the push and the tap.
  - JS heap 44.5 MB, of which 7.0 MB is lazy blobs;
  - engine and page 6.45 MB;
  - strips 2.38 MB.
- **Eviction and pacing ran:** 14 eviction passes dropped about 9 800 bodies, and about 1 600 were read again. One collection was paced, and the meter refused no block. Against the uncapped run this saves 1.5 MB of JS heap (46.0 to 44.5 MB). Pacing had almost nothing to reclaim: the heap at rest is live data.
- **What the extra JS state is:** HA's `Intl.DateTimeFormat` polyfill keeps its time-zone table, `tzData`, as 89 268 four-element arrays. They take **9.55 MB** at 32-bit. The stub harness never held them, because its `Intl` was a stub that swallowed the data. Without them, the real host's QuickJS heap is the harness's within 0.5 MB (27.0 against 27.5 MB).
- **No leak in our code.** The module map keeps no source. The shim keeps two redundant copies of each scoped style text, about 0.2 MB in all, which is bounded. The other suspects are HA's own data:
  - time-zone data 9.55 MB, locale data 0.29 MB;
  - icon packs 0.6 MB, kept because `indexedDB` is missing;
  - translations 0.36 MB.

  Nothing was fixed. The counters and the census were added for measurement.
- **Time at the equivalent cap (64-bit, warm cache):**
  - start-up 4.8–7.3 s of work (median 5.2 s), against 4.3–5.4 s uncapped;
  - a push 28–51 ms;
  - the tap 0.38–0.75 s of work, largest tick 95–161 ms.

  On the P4 by the docs' factor that is about 55–168 s, 0.3–1.2 s, and 4.4–17 s. The extra collections (8 against 5) stay within the noise.
- **Fit verdict against 24 MB: no.** At the minimal working cap the page needs 53–55 MB, 2.2–2.3× the budget. The levers measured here do not close the gap:
  - native `Intl` removes the 9.55 MB time-zone table;
  - blobs on SD remove 7.0 MB;
  - the icon packs remove 0.6 MB.

  With all three, the page still needs about 36 MB, 12 MB over. A later measurement puts native `Intl` at −18.4 MB, not −9.55, and the best case at about 25–26 MB ([below](#allocator-intl-entities-and-time-can-it-reach-about-30-mb)).

### Method

- **Build:** the simulator with `js-lazy-functions` (P4 `js` set plus web components), i686 in a container on `eb-ha`'s network, as above. The task asked for "32-bit wasm", but the simulator needs sockets, which `wasm32-wasip1` lacks. i686 has 4-byte pointers like the P4 and wasm32, but aligns `u64` to 4.
- **Limits:**
  - P4 defaults, `js_heap` (1.5 MB) and `dom_nodes` included;
  - raised where HA needs it: `script_bytes` and `subresource_bytes` 2 MB, `subresources` 2 000, `stream_queue` 256 KB, stack 1 MB, and the time budgets;
  - the Chrome user agent.

  `page_heap` was bisected.
- **Scenario, Overview:**
  - load and run 150 s;
  - check the DOM (26 `hui-card`, 10/3/3, 125 states);
  - a push: `light.bed_light` toggled over REST, then 30 s;
  - a tap: `action` on the first Overview tile, `weather.demo_weather_north`. It opens the more-info dialog and imports its chunks, so it is the heavier tap. Then 10 s.
- **Pass:** all of these:
  - the DOM checks;
  - the push shows in `hass.states`;
  - the dialog is open;
  - 6 183 page nodes after the tap, as uncapped;
  - no `page heap exhausted`, out of memory or `function body unavailable`.

  Boundary runs used no `--heap-report`, which would collect after each `--eval`. Totals at rest come from a separate run at the cap.
- **Measurement additions:**
  - `--stats` prints a `pressure` line: the meter's limit, collections, those the pacer brought forward, blocks refused, eviction passes, evict-alls on out of memory, scripts kept eager, and bodies read and evicted;
  - `--heap-report` (`QuickJsHost::memory_report`) evicts every idle body and collects. It then prints the meter's terms (QuickJS heap with blobs, node wrappers, module-map texts, classic texts, the rest), module states, the shim's styles, and QuickJS's `JS_ComputeMemoryUsage`. It also runs after each `--eval`, so a probe can drop data and read the delta;
  - the stub harness (`ha_time`) prints the same breakdown after an evict-all and a GC, and the imported module names with `EB_MODULES`.

### The bisection (32-bit, `page_heap`)

| `page_heap` | runs | result |
|---|---|---|
| 52 MB | 1 | **fails at load:** 7 of 26 cards. The facade refused DOM writes, and Lit failed on null nodes; nothing names the cause in the log |
| 54 MB | 1 | renders. The push did not show within the wait (at 58 MB it also showed late once); the tap's dialog render gets `page heap exhausted` and the dashboard falls to 1 card |
| 55 MB | 1 | renders, push and dialog, but 3 refused writes during the tap (degraded) |
| 56 MB | 3 | one refused write during the tap in both complete runs; 5 662 nodes after it instead of 6 183 (degraded). The third run's load was slowed by a parallel build (no verdict) |
| **57 MB** | 2 | **passes** both runs: no refused write, 6 183 nodes |
| 58 MB | 3 | passes (one run loaded slowly under load, then completed) |

The floor is set by the page side: the facade refuses DOM writes before the JS meter refuses a block (0 refused blocks at every cap). With 57 MB the core leaves the JS heap a limit of 49.7 MB, of which it uses 44.9 MB at rest. The ledger's estimate of the page plus reserves is about 7.3 MB of the budget; the bytes the page measures are 6.45 MB.

| at 57 MB, 32-bit | at rest (evict-all + GC) | peak (load) | peak (push and tap) | uncapped at rest (same session) |
|---|---|---|---|---|
| JS heap | 44.50 (blobs 7.00) | 44.78 | 45.54 | 46.04 |
| engine and page (incl. wrappers 0.44) | 6.45 | | | 6.42 |
| strips | 2.38 | 2.38 | 2.38 | 2.38 |
| **total** (process heap minus the 1.17 MB framebuffer) | **53.33** | **53.59** | **54.74** | **54.84** |

**Counters at the cap** (end of the scenario):
- 8 collections, 1 paced, 0 refused blocks;
- 14 eviction passes (10 during load), about 9 800 bodies evicted;
- 6 300 bodies read against 4 750 uncapped;
- no evict-all on out of memory, no script kept eager.

Uncapped, at 4 collections, the pacer's floor (live + limit/64, about 6 MB at a 400 MB limit) alone explains the fewer collections. So the count is not evidence of pacing; the 1 paced collection is.

### Census: real host against the stub harness (32-bit, at rest, every idle body evicted, after a GC)

MB. Host: the Overview at rest. Stub: the brief named `ha_real`, which measures bytecode only; the page run of the stub harness is `ha_time` (the run behind lazy-functions.md's 38.9 MB), wasm32. Its fixtures come from an earlier `eb-ha` instance of the same image; all 134 chunk names (content hashes) exist in this container. The QuickJS rows are requested bytes (`JS_ComputeMemoryUsage`). The allocator rows differ by allocator (glibc against wasm dlmalloc).

| category | host | host without `tzData` | stub | host − stub |
|---|---|---|---|---|
| objects | 215 349 / 7.39 | 125 629 / 4.31 | 108 535 / 4.14 | +3.25 |
| properties | 3.90 | 3.21 | 2.88 | +1.02 |
| shapes | 1.49 | 1.48 | 1.23 | +0.26 |
| arrays' elements | 510 541 / 3.90 | 64 201 / 0.49 | 40 955 / 0.31 | +3.59 |
| strings | 54 496 / 3.89 | 3.89 | 21 788 / 6.79 | −2.90 (the stub's fixtures) |
| atoms | 2.59 | 2.59 | 2.40 | +0.19 |
| functions (of which bytecode) | 2.26 (0.28) | 2.26 | 2.31 (0.31) | −0.05 |
| **blocks, requested** | 755 483 / **25.90** | 486 121 / 18.71 | 415 908 / **20.50** | +5.40 |
| allocator overhead (8 B per block plus rounding) | 10.89 | 8.30 | 7.00 | +3.89 |
| **QuickJS `malloc_size`** | **36.79** | 27.01 | **27.50** | +9.29 |
| lazy blobs | 7.00 | 7.00 | 7.29 | −0.29 |
| counter residual (real allocator against QuickJS's count) | 1.56 | 1.79 | 3.39 | |
| **JS heap (meter)** | **45.35** | 35.80 | **38.18** | +7.17 |
| node wrappers (meter, Rust) | 0.44 | | — | |
| module texts, classic texts, response bodies (meter) | 0 | | — | |
| stub DOM (inside the QuickJS rows) | — | | 0.43 | |
| engine and page: DOM, style, layout, Stylo, fixed (Rust) | 6.45 (incl. wrappers) | | — (stub DOM in JS) | |
| strips | 2.38 | | — | |

- **The difference is `tzData`.**
  - Dropping it in place collected 9.55 MB: 89 720 objects, 446 340 array elements, 269 362 blocks (about 107 B per transition at 32-bit).
  - Without it the host's QuickJS heap is the stub's within 0.5 MB, although the stub's heap still holds its fixtures (about 2.9 MB of strings) and its JS DOM (0.43 MB).
  - Allowing for those, the host keeps 1.5 MB (requested bytes) to 2.8 MB (`malloc_size`) more of HA's own state: the icon packs (0.6 MB) and the native DOM's per-node JS objects.
- **The earlier "about 15 MB" was too high.** It subtracted 7.6 MB for the stub's DOM and fixtures, but at rest the stub holds about 3.3 MB of them.
- **Allocator overhead is a quarter of the QuickJS heap** (10.9 of 36.8 MB): 755 000 blocks at 8 B each plus glibc's rounding. A device allocator (TLSF in PSRAM) has a per-block header too, so this is not a host artefact. Small blocks are its cost. `tzData` alone is 270 000 of them.

### The suspects

| suspect | verdict | evidence |
|---|---|---|
| **module map keeps source after compile** | **cleared** | 132 entries, all compiled, 0 waiting as text, 0 B held. Functions keep 0.28 MB of bytecode and 0.05 MB of line tables and no source (the lazy writer strips it). The core moves the page scripts' sources out at start and keeps none |
| **the shim's CSS copies per sheet and tag** | **real, small, bounded; not fixed** | 76 distinct scoped styles. Each scoped text is held as the `Keep::Styles` key (an atom, 0.11 MB in all), again in each sheet's per-tag entry (about 0.11 MB), and as the `<style>` text in the DOM (150 KB with the page's own styles), besides Stylo's parsed rules. About 0.2 MB in JS is redundant; it is freed with the last use and capped at 256 styles. Keying by a hash would remove it; recommended, not done (under 1 % of the budget, and not a leak) |
| **`Intl` polyfill and time-zone data** | **real, HA's, the largest item** | QuickJS has no `Intl`, so HA installs formatjs and loads `add-all-tz.json` (1.35 MB). `Intl.DateTimeFormat.tzData`: 452 zones, 89 268 transitions, 9.55 MB collected when dropped. The locale data of all polyfills (`localeData`): 0.29 MB. The remedy is native `Intl` (home-assistant-real.md wall 5b, 2–3 weeks), which moves this to flash |
| **translations and icons kept as strings** | **real, small, HA's** | Translations: three files (283 KB of JSON) parse to 0.36 MB. The stub held the same, so they are not in the diff. Icons: the Overview fetched 11 MDI packs (582 KB of JSON), 0.61 MB parsed (re-fetched and kept in a probe; the delta at the next report) |
| **what HA caches when `indexedDB` is missing** | **real: the icon packs stay** | In the shipped `ha-icon`, a fetched pack waits in a module-level map until a debounced write copies it into IndexedDB. Only that write's transaction deletes it from the map. Without `indexedDB` the store's `open` throws (the two logged rejections), the transaction never runs, and every pack the page touched stays for its life: 0.6 MB here, up to 3.25 MB if all packs are touched. Chrome on a cold start holds them too, until the write. In the loaded chunks `ha-icon` is the only importer of the IndexedDB module |

No suspect is a leak in our code, so nothing was fixed. The census tooling is the change.

### Time at the cap (64-bit)

The 32-bit cap does not carry to 64-bit, where the heap is 1.48× larger. The equivalent cap gives the same headroom over the heap at rest (meter limit minus used: 4.8 MB at 32-bit). That is `page_heap` = 79 MB: meter limit 69.0 MB, used 66.8 MB. Every capped run passed the oracle (6 183–6 189 nodes after the tap, push and dialog seen, no refused write).

Native Windows x86_64 release, wall clock, on a machine shared with other builds. Runs alternated, capped and uncapped. Each started from a copy of one warm HTTP cache, as the earlier measurement's runs did. With a fresh cache dir per run, start-up measured 6.8–7.7 s both capped and uncapped: cold-cache runs, not comparable to the earlier 3.9–5.5 s.

| warm cache | uncapped (4 runs) | **capped at 79 MB** (5 runs) | P4 estimate, capped (×11.5–23) |
|---|---|---|---|
| Overview start-up, work | 4.3–5.4 s (one 9.8 s) | **4.8–7.3 s** (median 5.2) | **55–168 s** |
| of which compile | 1.07–1.58 s | 1.17–1.95 s | 13–45 s |
| collections in start-up | 5 | 8 | |
| eviction passes, bodies evicted | 0 | 5, about 9 200 | |
| push (largest tick) | 35–43 ms | **28–51 ms** | **0.32–1.2 s** |
| tap opening more-info: work over 8 s (largest tick) | 0.34–0.62 s (98–134 ms) | **0.38–0.75 s (95–161 ms)** | **4.4–17 s (1.1–3.7 s)** |

- **The cap's cost is within the noise:** the capped median start-up is about 0.3 s above the uncapped one, and compile time, which the cap does not touch, varies as much.
  - Three more collections in start-up cost about 15 M host instructions each (home-assistant-real.md), tens of ms on the host; on the P4 that is 0.2–0.4 s.
  - Body reloads after eviction are copies from the blob in RAM.
- **The verdict on time stands:** start-up is 11–34× past J2's 5 s load budget, and a push passes the 200 ms callback budget.

### Rerun

As the first [Rerun](#rerun), with these changes:
- `--limit page_heap=57M` (32-bit) or `79M` (64-bit), and no `js_heap`, `dom_nodes` or `stream_queue` above the defaults or 256 KB;
- `--seed-storage http://127.0.0.1:8123 hassTokens <file>` with a token from the refresh grant (`hassUrl` the page's origin, `clientId` the onboarding client), instead of logging in through the page;
- the steps `--wait 150000 --eval census.js --eval state.js --wait 30000 --eval state.js --eval tap.js --wait 10000 --eval state.js --eval census.js`, with the REST toggle 5 s after the census line;
- `--heap-report` for the census. A probe that empties `Intl.DateTimeFormat.tzData` in place, followed by an empty `--eval`, reads its size.

The stub side: `cargo build --release -p js-spike --example ha_time --features lazy --target wasm32-wasip1`, then run it under Node's WASI on `<s>/fe` with `index-time.html` and `fx.json` (set `EB_MODULES` in the WASI env for the module list).

## Allocator, Intl, entities and time: can it reach about 30 MB?

Date: 2026-12-03. A fresh `eb-ha` container from the same image (`sha256:24e541dd…be847`, HA 2026.11.3, `default_config:` and `demo:`, 125 entities), with a new config directory, removed afterwards with its image. No real install was contacted. Everything here is measurement: the browser is unchanged, and nothing HA-specific went into it.

### Short answer

- **The 10.89 MB of "allocator overhead" is QuickJS's own arena, not glibc and not the meter's model.** Our QuickJS-ng fork serves every block up to 504 B from size-classed 4 KB arenas. `malloc_size` charges each block its class size, which includes an 8-byte header per block (`ref_count` and the GC type live there). The census row was `malloc_size` minus QuickJS's walk of its own structures, and the walk also misses real data. The meter counts the arenas, so it already includes all of this.
- **On the device the meter under-counts slightly** (a defect, [below](#the-meter-on-the-device-a-small-under-count)). TLSF adds 4 B per backing block, and the `memalign` path that Rust takes on ESP-IDF strands up to 20 B more. Replayed through ESP-IDF's own TLSF, that is about 0.5 MB on HA (1 %), plus about 1 MB of fragmentation high-water.
- **`Intl` is the big lever: 18.4 MB, not 9.55.** HA loads its `Intl` polyfills because QuickJS has no `Intl`. A test-only shim that passes all of HA's feature tests stops every polyfill from loading. The page renders the same, and the JS heap at rest drops from 44.65 to 26.22 MB.
- **New minimal cap with the shim: `page_heap` = 35 MB** at 32-bit, against 57 MB, with 34 and 33 MB failing ([bisection](#minimal-cap-with-the-shim)). At that cap the page measures **33.7 MB at rest** and 34.0 MB at peak.
- **Best case with every known lever: about 25 MB at rest** (about 26 MB on the device), against the 22–24 MB working figure. The levers are native `Intl`, the blobs on SD, the icon packs dropped, a smaller arena header and lazy atoms. Without the arena-header change it is about 27 MB.
- **Time factor:** calibrated on JS execution in P4 QEMU against host callgrind, it is **1.46** (compile 1.49–1.55), against the assumed 1.6. P4 times in this doc are 3–9 % pessimistic.
- **Native `Intl` sizes, for the `js-intl` work:**
  - icu4x with compiled data is about 0.87 MB of code and data for date, number, plural and relative-time formatting in English (wasm proxy). Date formatting alone is 0.83 MB.
  - jiff's time-zone database is 0.27 MB, and chrono-tz is 0.94 MB.
  - A hand-written English subset with a current-rules zone table is about 20–40 KB.
  - The RAM cost is near zero when the tables stay in flash.

### What the 10.89 MB is

- **The census row** "allocator overhead (8 B per block plus rounding)" was `malloc_size − memory_used_size` from `JS_ComputeMemoryUsage`.
  - `malloc_size` charges a small block (up to 504 B) at its arena class size (16, 24, … 128, then steps of 16 and 32 up to 512). The class size includes the 8-byte `JSMallocBlockHeader`, which holds the block index, the size class, and the GC fields `ref_count`, type and mark that the fork moved out of the objects. A large block is charged at its usable size plus 8.
  - `memory_used_size` is QuickJS's walk of its own structures, an estimate that misses some blocks.
- **glibc never sees these blocks.** Below QuickJS it gets one request per 4 KB arena and one per large block. On i686 its own cost for those is within 0.15 MB of the meter at rest.
- **The meter (`alloc.rs`) counts those backing blocks** at usable size plus 8 B, so it already includes the arena headers, the rounding and the arenas' free slots.
- **The split**, measured at rest with the full `Intl` shim:
  - 328 332 blocks, from a 32-bit build whose arena passes every block to the counting allocator (`CFLAGS_i686_unknown_linux_gnu=-D__SANITIZE_ADDRESS__`, the fork's own switch for that). Its page reached the same 4 781 nodes.
  - The live histogram comes from the allocation trace (`EB_ALLOC_TRACE`, below).

| | MB |
|---|---|
| requested by QuickJS: small blocks (326 630) + large (1 702) | 11.98 + 2.85 = 14.83 |
| arena header, 8 B per small block | **2.49** |
| rounding to 8 B | 0.61 |
| class steps above 128 B | 0.05 |
| arenas' free slots and headers (the meter's JS heap minus blobs minus `malloc_size`) | 1.37 |
| data the walk does not count (`memory_used_size` 12.94 against 14.83 requested) | 1.89 |

  - At this point `malloc_size − memory_used_size` is 5.73 MB. Per-block cost is 3.15 MB of it, and the rest is data the walk misses.
  - Without the shim (755 000 blocks) the header alone is 5.8 MB of the 10.89.
- **Block sizes:** 27 % are 16 B or less, 23 % 17–32 B, 37 % 33–64 B, 11 % 65–128 B, and 2 % larger.

**A pooled small-block allocator already exists: it is this arena.** What is left to gain is the header.
- **Header-less size classes** (8-byte steps to 128 B, then 16 and 32), with the class found from the arena's address: the same small blocks would cost 12.64 MB instead of 15.13. That is −2.5 MB as an upper bound.
- **Realistic: about −1.7 MB.** GC objects (about 105 000 of the 327 000 blocks: objects, functions, shapes) need their `ref_count` and mark back in the object, while property arrays, strings and the rest need no header.
- **Effort:** a fork change in `js_arena_malloc`/`js_arena_free` and in the GC's header access. It is general, not tied to HA. Finer classes gain nothing: class steps are 0.05 MB.

### The meter on the device: a small under-count

On the P4, Rust's `System` allocator sees `align_of::<u64>()` = 8 from rquickjs, above ESP-IDF's `MIN_ALIGN` of 4. So every QuickJS backing block goes through `posix_memalign(8, …)` → `heap_caps_aligned_alloc_default` → `multi_heap_aligned_alloc_offs` → `tlsf_memalign_offs` (IDF 5.5.5; the P4 has no ROM TLSF).
- **TLSF's cost per block:** the 4-byte size word. The `memalign` path searches for size + 8 + 16 B. Whenever the free block starts 4 bytes off an 8-byte boundary, which follows every used block whose size is a multiple of 8, it splits off a 16 B free block plus its 4 B header in front. Only requests of 16 B or less, on the plain `malloc` path, can reuse that block.
- **`realloc`** takes Rust's fallback (allocate, copy, free) on the same path.

**Replay.** The trace of the baseline run at 57 MB (187 000 backing-block operations: arenas and large blocks) was replayed against IDF 5.5.5's `tlsf.c`, built with `-m32`. Each block goes through the device's exact path: rquickjs's riscv32 rounding to 8 with an 8 B header, then `tlsf_memalign(8, …)`.

| at rest (peak) | MB |
|---|---|
| meter, riscv32 model (usable + 8 per block) | 37.66 (37.97) |
| TLSF, as its heap accounting sees it (block + 4) | 37.70 (38.21) |
| stranded `memalign` gaps at rest (9 704 free blocks under 64 B) | 0.19 |
| TLSF high-water (address space the pool needed) | 38.64 (38.64) |
| the same blocks through `tlsf_malloc` (no aligned path): high-water | 38.66 |
| i686 glibc, `mallinfo2` in use / arena | 37.81 / 38.32 |

- **The rest of the process** (54 000 blocks: engine, DOM, style, strips) goes through plain `malloc` and pays the 4-byte header: +0.27 MB (`--heap-report`'s new "TLSF malloc" figure). Those blocks are not metered by QuickJS's counter, but by the core's ledger.
- **Defect:**
  - The meter models a backing block as usable + 8. The device charges usable + 8 + 4, plus up to 20 on the `memalign` path when the gap is stranded.
  - On HA that is about 0.2 MB in the JS heap and 0.5 MB in the process, about 1 %. The fragmentation high-water adds about 1 MB, which any allocator has.
  - Small pages lose a few hundred bytes. CI's P4 idle check agrees: 151 664 B by the meter against 152 468 B by the system heap. The system heap does not see stranded gaps, since it counts them as free.
- **Corrected per-block model:** `usable + 8 + 4`, and `+ 20` for blocks that took the `memalign` path. Alternatively, keep the model and reserve 2 % of the budget.
- **Closed (2026-12-31, ADR 0030 amendment "the device allocator's cost, priced per block"):** the measured check prices every block of the process with TLSF's own model (`alloc::tlsf_overhead`), QuickJS's backing blocks included; the meter is left as is so they are not counted twice. The "+20" is a free block in front of an aligned one, so a hole, not bytes in use; the holes stay with the P4's margin and the alarm's block line, provisionally until a board measurement (H1).
- **Fix options** (not done here):
  - charge 12 B per block in `alloc.rs` on `espidf`;
  - give QuickJS a device allocator that calls `heap_caps_malloc` for its 4 KB arenas, laid out so that 4-byte alignment suffices. That would avoid the aligned path and the gaps.

### Intl: the feature tests and a shim

QuickJS-ng has no `Intl`. HA's `intl-polyfill` module runs formatjs's `should-polyfill` tests and imports each polyfill that fails. The shipped `app.js` of 2026.11.3 matches the fork's `src/resources/polyfills/intl-polyfill.ts`, except that the shipped `PluralRules` test is formatjs's.

| polyfill | what HA's test requires (shipped code) |
|---|---|
| `getCanonicalLocales` | exists, and `getCanonicalLocales("und-x-private")[0] !== "x-private"` |
| `Locale` | `new Intl.Locale("und-x-private").toString() !== "x-private"`; an `en-US` locale has `getWeekInfo`, `getCalendars`, `getCollations`, `getHourCycles`, `getNumberingSystems`, `getTimeZones` and `getTextInfo`; the prototype has a `variants` getter |
| **`DateTimeFormat`, then the time-zone data** | `typeof BigInt !== "undefined"` (true in QuickJS), and all of: `formatToParts` and `formatRange` on the prototype; `formatToParts(0)` of `{hourCycle: "h11", hour: "numeric"}` has `dayPeriod` as its third part; `{dateStyle: "short", hour: "numeric"}` throws; `resolvedOptions().dateStyle` is kept; `supportedLocalesOf([locale])` keeps the locale |
| `DurationFormat` | exists (and `BigInt`) |
| `DisplayNames` | region `CA` is not `"CA"`, script `arab` is `"Arabic"`; `supportedLocalesOf` |
| `ListFormat` | `supportedLocalesOf` |
| `NumberFormat` | `{style: "unit", unit: "bit", unitDisplay: "long", notation: "scientific"}` formats `1e4` as `1E4 bits`; compact with 3 significant and 2 fraction digits and `roundingPriority: "morePrecision"` formats `1e8` as `100.00M`; `formatRange`, `formatRangeToParts`, `formatToParts`; `supportedLocalesOf(["es"])` non-empty |
| `PluralRules` | `new Intl.PluralRules("en", {minimumFractionDigits: 2}).select(1) !== "one"`; `supportedLocalesOf` |
| `RelativeTimeFormat` | `supportedLocalesOf`; `resolvedOptions()` has `numberingSystem` |

- **The time-zone table loads only with the `DateTimeFormat` polyfill.** `polyfillTimeZoneData` fetches `add-all-tz.json` (1.35 MB) and calls `Intl.DateTimeFormat.__addTZData`. That call **unpacks every zone eagerly, in one call**: `tzData[zone] = transitions.map(...)`, one 4-element array per transition, 452 zones, transitions to 2099.
- **Zones HA asks for: one.** Over load, push and tap HA built 5 `DateTimeFormat`s, all for the user's zone. That zone is `UTC` in the test instance, whose `time_zone` is `UTC` and whose user setting is `local`.
- **The shim** is test-only: injected into the test instance's `index.html` before HA's scripts, and not in the browser.
  - 226 lines (14 KB) of English, UTC-only `Intl`: `getCanonicalLocales`, `Locale`, `DateTimeFormat`, `NumberFormat`, `PluralRules`, `RelativeTimeFormat`, `ListFormat`, `DisplayNames` and `DurationFormat`. It passes every test above.
  - With it **no polyfill loads**: 122 modules instead of 132, and no locale or time-zone data.
  - The page renders the same: 4 781 nodes against 4 780, 28 `hui-card`, and the push and the tap work.

| 32-bit, at 57 MB, at rest | polyfills (baseline) | shim for `DateTimeFormat` only | full shim | baseline − full shim |
|---|---|---|---|---|
| JS heap (meter) | 44.65 | 30.28 | 26.22 | **−18.43** |
| of which lazy blobs | 7.00 | 6.93 | 6.18 | −0.82 (the polyfill chunks) |
| QuickJS `malloc_size` | 36.97 | 21.88 | 18.67 | −18.30 |
| objects / arrays | 216 208 / 111 376 | 88 466 / 15 510 | 76 283 / 9 844 | |
| strings / atoms (MB) | 3.95 / 2.60 | 2.63 / 2.55 | 2.44 / 1.94 | |
| engine and page (process − JS heap − strips − framebuffer) | 7.05 | 6.57 | 6.41 | −0.64 |
| **total** (process heap − framebuffer) | **54.08** | **39.23** | **35.01** | **−19.07** |
| peak during load | 54.74 | 40.05 | 35.69 | |

- **`DateTimeFormat` alone accounts for 14.4 MB:** its polyfill, its locale data and the time-zone table. The other eight polyfills cost 4.1 MB more. In the `DateTimeFormat`-only run, 131 modules loaded and every other polyfill installed; the page was the same (4 783 nodes).

- **Why −18.4 and not −9.55:** the census counted only `tzData` (9.55 MB). The polyfills' own state goes too: formatjs's locale-matching tables, the `Locale` data, number-format patterns, and the parsed locale data. Arrays drop from 111 000 to 9 800 and objects by 140 000.
- **The shim's own heap is negligible** (one 14 KB script). A native `Intl` costs no heap for its tables if they are read from flash in place.

### Minimal cap with the shim

Same scenario and pass criteria as the [bisection above](#the-bisection-32-bit-page_heap): load, the DOM checks, a REST push, a tap, 4 781 nodes after it, and no refused write, out of memory or unavailable body. One run per cap.

| `page_heap` | meter limit at rest | used at rest | result |
|---|---|---|---|
| 57 MB | 49.40 | 26.68 | passes |
| 39 MB | 31.40 | 25.87 | passes (no push in this run: the harness fired it late) |
| 37 MB | 29.40 | 25.84 | passes (no push, as above) |
| **35 MB** | 27.40 | 25.82 | **passes**: push seen, tap toggles, 4 781 nodes, 0 refused blocks |
| 34 MB | 30.37 | 25.62 | **fails**: `node not found` 310 times, 1 874 nodes, and the tap target never rendered |
| 33 MB | 28.12 | 25.77 | **fails**: the facade refuses DOM writes (`node not found` 232 times). 10 of 28 cards render, 2 664 nodes |

At 35 MB, 32-bit, at rest, the page totals **33.66 MB**: JS heap 25.36 MB (blobs 6.18), engine and page 5.92 MB, strips 2.38 MB. Peak during load is 33.93 MB, and 33.87 MB over the push and the tap. The peak is the heap at rest: it grows steadily during load and has no transient spike.

### Native Intl: size

Measured as `wasm32-unknown-unknown` release builds (`opt-level = "z"`, LTO, strip) of a one-call program per crate, minus an empty program's 22 KB. Riscv32 or Xtensa code is typically 1–1.5× wasm. Each program uses the API HA needs in English.

| crate(s) | what | size | licence (ADR 0005/0008) |
|---|---|---|---|
| `icu` 2.1 + `icu_experimental` 0.4, `compiled_data` | DateTimeFormat + decimal NumberFormat + PluralRules + RelativeTimeFormat, `en` | **868 KB** | Unicode-3.0: allowed |
| `icu` 2.1, `compiled_data` | DateTimeFormat only | 834 KB | |
| `icu` 2.1, `compiled_data` | decimal + plural rules | 59 KB | |
| `jiff` 0.2, `tzdb-bundle-always` | zone lookup + formatting, all IANA zones | 475 KB = 208 KB code + 267 KB tzdb (204 KB of it the concatenated TZif data) | Unlicense OR MIT: MIT allowed |
| `chrono-tz` 0.10 + `chrono` | the same | 939 KB (zones compiled as code) | MIT OR Apache-2.0 |
| hand-written (estimate) | English `DateTimeFormat`/`NumberFormat`/`PluralRules`/`RelativeTimeFormat` as HA uses them: the shim's 14 KB of JS is the logic | 20–40 KB of code | ours |

Time-zone tables, measured on the data:

| table | size |
|---|---|
| HA's `add-all-tz.json` | 1.35 MB of JSON, 9.55 MB unpacked in the heap |
| the same 452 zones and 89 268 transitions (to 2099), packed: varint time deltas, a per-zone type table | 325 KB (279 KB from 1970) |
| IANA tzdata 2026f compiled TZif, 598 zones | 350 KB |
| **current rules only**: zone names plus each zone's POSIX TZ footer (correct from the last rule change on, which covers live dashboards and recent history) | **17 KB** |

- **(a) Compiled into the firmware and read in place from flash** (`.rodata`, mapped through the cache): flash is the table plus the code. The RAM cost is one small native object per formatter (HA built 5) and no table bytes.
  - English subset with current rules: about 40–60 KB of flash.
  - Full transitions instead: about +0.3 MB.
  - icu4x: about 0.9–1.3 MB.
- **(b) The table as a store file, read per zone:** flash or SD holds 17–350 KB. RAM holds the one zone in use: a POSIX rule is about 30 B, and a zone's full transitions are at most a few KB. The cost is one read per zone on first use.
- **Recommendation for `js-intl`:** hand-written English formatters plus the current-rules table compiled in. HA asks for one zone, and the tests above define the surface. icu4x is about 20× larger in flash, for locales the device does not need.

### Time factor, calibrated

Before this section, P4 time assumed P4 instructions = 1.6 × host x86_64 instructions, fitted on compile and bytecode load only.

**Method.** The same build and inputs on both sides: the `js-bench` suite of the CI run on `main` at `b6051fc` (cross-p4 job, QEMU `-icount shift=0`, so a printed guest ms is a million instructions), against callgrind on the same commit. The host was x86_64 release with QuickJS assertions off as on the device (`--features bench,js-lazy-functions,rquickjs/disable-assertions`), valgrind 3.19, inclusive counts.

| work | host (callgrind) | P4 (QEMU icount) | P4 / host |
|---|---|---|---|
| cold compile, 104 400 B | 63.9 M (`QuickJs::compile_raw`) | 94.9 M | **1.49** |
| page scripts' compile, dashboard and htmx, both passes | 53.5 M (`compile_classic` within the page run) | 2 × 41.4 M | **1.55** |
| page scripts' top-level run, both passes | 4.0 M | 2 × 2.6 M | 1.29 (small) |
| **event phase**: timers, clicks, and the stub DOM in JS, both passes | 871 M (the event loop and the click calls) | 2 × 635.8 M | **1.46** |

- **Run time 1.46, compile 1.49–1.55**, against the assumed 1.6. The event phase is the first measured JS-execution figure; before, 1.6 was assumed there.
- **Caveat:** the P4 prints the event phase of the first pass only. The stripped-bytecode pass runs the same scripts and events, so it is taken as equal.
- **Effect:** P4 times in this doc scale by 0.91–0.97. For example, start-up at the cap becomes about 50–163 s instead of 55–168 s. The verdict on time stands.

### Best case with all known levers (32-bit, at rest)

| step | MB |
|---|---|
| stock frontend at the old minimal cap (57 MB), this instance | 54.08 |
| native `Intl` (the shim stands in), at its minimal cap (35 MB) | **33.66** |
| lazy blobs on SD (`js-lazy-store-sd`) | −6.18 → 27.48 |
| icon packs not kept (an IndexedDB, [below](#indexeddb-what-ha-uses)) | −0.6 → 26.9 |
| arena header for non-GC blocks (fork change) | −1.7 → 25.2 |
| lazy atoms and the shim's duplicate style keys ([lazy-functions.md](lazy-functions.md) open items, census suspects) | −0.5 → **24.7** |
| device: TLSF headers and `memalign` gaps | +0.5 → **25.2** |
| fragmentation headroom (TLSF high-water) | about +1 |

- **About 25–26 MB on the device**, about 27 MB without the fork's arena change. That is 1–4 MB over the 22–24 MB target and well under "about 30". Peak is at most 0.3 MB above rest at this scale.
- **Not counted:**
  - the strips (2.38 MB; a one-screen strip cache was estimated at 1.25 MB in home-assistant-real.md);
  - Shadow DOM in the engine, which changes the page's node count;
  - more entities: about +0.5 MB for 500 ([below](#500-entities)).

### 500 entities

The same instance with 375 template sensors added (`sensor.fixture_000` to `_374`, each a `template:` sensor with state `{{ i * 3 }}` in W and no area, appended to `configuration.yaml`), 500 entities in all. `/api/states` grows from 59 KB to 189 KB; a fixture is about 350 B of JSON. The overview renders as before (4 781 nodes): HA's home view shows areas and summaries, and the fixtures have no area. So this measures HA's entity store, not a page that shows 500 entities. Full shim, 32-bit, the same scenario and checks.

| at rest, after a GC (MB) | 125 entities (at 57 MB) | 500 entities (at 400 MB) | difference |
|---|---|---|---|
| JS heap (meter) | 26.22 | 26.74 | **+0.52** |
| QuickJS `malloc_size` | 18.67 | 19.17 | +0.50 |
| objects / strings | 76 283 / 22 219 | 78 523 / 25 219 | +2 240 / +3 000 |
| **total** (process heap − framebuffer) | 35.01 | 35.42 | +0.41 |
| JS heap peak during load | 26.63 | 27.18 | +0.55 |

- **About 1.4 KB of heap per entity**, about 4× its JSON. These are minimal entities; entities with more attributes cost more, roughly in proportion to their JSON.
- **At the 35 MB cap: not measured** (the run's files were lost). With 125 entities that cap left 1.6 MB of meter headroom at rest, and 34 MB already failed. So 500 entities likely need 35–36 MB.
- **Extrapolated:** 1 000 such entities add about 1.2 MB over 125. A dashboard that shows them adds DOM and card objects on top, which this run does not measure.

### IndexedDB: what HA uses

All of HA's IndexedDB use in the shipped frontend is `idb-keyval`, and its only store is the icon cache (`hass-icon-db` / `mdi-icon-store`).
- **The calls:**
  - `indexedDB.open(name)`, with no version, and `onupgradeneeded` → `result.createObjectStore(name)`;
  - `onsuccess`/`onerror` on the request, and `db.onclose`;
  - `db.transaction(store, "readonly" | "readwrite").objectStore(store)`;
  - `store.get(key)`, `store.put(value, key)` and `store.clear()`;
  - each request's `onsuccess`/`onerror` and `result`, and the transaction's `oncomplete`/`onabort`/`onerror`.
- **What HA does not use:** no `getAll`, no cursors, no indexes, no key ranges, no versions, no `deleteDatabase`. (The `createIndex` hits in the bundle are Fuse.js search.)
- **Keys and values:** keys are strings, the icon names plus `_version`. Values are strings, the SVG paths.
- **A minimal IndexedDB on the `BlobStore`** is therefore one string-keyed map per database and store, with asynchronous request objects. With it, the icon packs (0.6 MB here, up to 3.25 MB) leave the heap after HA's debounced write.

### Memory-mapped flash

**Window limits (IDF 5.5.5 `soc_caps.h`, `ext_mem_defs.h`, `Kconfig.cache`):**

| | P4 | S3 |
|---|---|---|
| MMU | one per target, flash and PSRAM, each 1 024 entries × 64 KB = 64 MB of virtual space (flash at `0x4000_0000`, PSRAM at `0x4800_0000`) | one shared MMU, 512 entries × 64 KB = 32 MB of data space (`0x3C00_0000`–`0x3E00_0000`) for flash `.rodata`, mapped partitions and PSRAM together |
| room left | the whole 16 MB flash and 32 MB PSRAM fit at once | 32 MB minus PSRAM (8 MB, 128 pages) minus the app's mapped `.rodata` |
| cache | L2 128 KB by default (256 or 512 KB selectable), shared by flash and PSRAM, plus L1 | D-cache 32 KB by default (16 or 64 KB) |
| reads on a miss | flash QSPI at 80 MHz (about 40 MB/s) against hex PSRAM at 200 MHz DDR (several hundred MB/s): flash misses are roughly 10× slower | flash QIO at 80 MHz (about 40 MB/s) against octal PSRAM at 80 MHz DDR (about 160 MB/s): about 4× |

Writing to flash suspends the cache for anything mapped. A store partition rewritten while the page runs therefore stalls readers.

- **(a) Native `Intl` tables in a mapped partition, or simply in `.rodata`:** fits easily, at 17–350 KB, and is read in place. Lookups touch one zone, so cache misses do not matter.
- **(b) The lazy bodies in a mapped partition instead of on SD:**
  - **Reads:** a mapped store saves the SD read call and its buffer, but a body is still copied into the heap when loaded. `JS_ReadFunctionBytecode` rewrites every atom operand in place (`put_u32(bc_buf + pos + 1, atom)`): file atom indices become this runtime's atoms. `JSFunctionBytecode` and its constant pool are refcounted GC objects.
  - **Executing in place** would need atom operands that do not depend on the runtime: a fixed atom table pinned at runtime start, like the predefined atoms below `JS_ATOM_END` that are never refcounted. It would also need immortal, read-only function objects. The saving is only the resident bytecode: 0.28 MB at rest (function code) out of 2.27 MB of function objects. Headers, closures and constant pools stay in RAM.
  - **`JS_READ_OBJ_ROM_DATA`** is defined as 0 in our QuickJS-ng ("obsolete, broken by ICs"). Upstream's inline caches wrote into the bytecode; this version has no ICs (no opcode writes into `byte_code_buf`), but the reader still copies and rewrites atoms.
  - **Flash room on the P4 board:** 16 MB flash; nvs and phy below 64 KB; the app is about 8.6 MB against a 12 MiB budget. A mapped data partition gets about 3.9 MB with a 12 MiB app slot, or about 7 MB if the app slot is cut to about 9 MB. HA's 6.2–7.0 MB of blobs only fit in the second case, so SD stays the store for HA-sized sites.

**Page faults are not available.** An access to an invalid MMU entry raises a cache error interrupt on both chips: "MMU entry fault" on the S3, and an L1/L2 access error on the P4. It is not a precise, restartable exception. IDF routes it to `ETS_CACHEERR_INUM` and panics (`components/esp_system/port/soc/esp32{s3,p4}/cache_err_int.c`: "We use that here to panic the CPU"). So a "map on first touch, then retry the instruction" scheme cannot be built on the MMU. Swapping data needs software checks: a placeholder object, as below.

### More PSRAM?

No ESP32-P4 part or board has more than 32 MB of PSRAM.
- **The chip:** the [ESP32-P4 datasheet](https://documentation.espressif.com/esp32-p4-chip-revision-v1.3_datasheet_en.pdf) (chip revision v1.3, datasheet v1.2) lists ESP32-P4NRW16 (16 MB) and ESP32-P4NRW32 (32 MB) in-package PSRAM. It says that "PSRAM is not pinned out", so a board cannot add external PSRAM. The controller and MMU address up to 64 MB, but no part fills it.
- **Espressif's boards:** the [ESP32-P4X-Function-EV-Board](https://docs.espressif.com/projects/esp-dev-kits/en/latest/esp32p4/esp32-p4x-function-ev-board/user_guide.html) ships with 32 MB. The [ESP32-P4-Function-EV-Board guide](https://docs.espressif.com/projects/esp-dev-kits/en/latest/esp32p4/esp32-p4-function-ev-board/user_guide.html) says the chip "supports up to 32 MB PSRAM".
- **Third-party boards** found in a search (Waveshare, Olimex, Adafruit) carry 16 or 32 MB.

32 MB stays the ceiling.

### Read-only data in mapped flash: what QuickJS writes

With the shim at rest, atoms are 1.94 MB (34 560), strings 2.44 MB (22 219) and function objects 2.19 MB (18 568, of which bytecode 0.28 MB).
- **Atoms from code:** about 0.9–1.2 MB of the 1.94 MB. home-assistant-real.md section 5 measured 0.94 MiB of atoms for the functions that ran and 1.22 MiB for all chunks. The rest are created at run time, mostly property names from JSON: states, attributes and translations.
- **Strings:** mostly run-time data: states, translations (0.36 MB), icon packs (0.6 MB), CSS texts. Code constants (constant-pool strings and template strings Lit keeps) are an estimated 0.3–0.5 MB. This was not measured directly: a JS probe cannot see which strings a constant pool holds.
- **Upper bound of an "immortal read-only data in flash" patch:** about 1.5–2 MB (code atoms, resident bytecode and constant strings).

**Where QuickJS-ng writes into these objects** (our fork, `quickjs.c`):
- **Every string, atom and function is refcounted.** `ref_count` lives in the 8-byte arena header just before the object (`JSMallocBlockHeader`), and every dup and free writes it. Predefined atoms (below `JS_ATOM_END`) are the only constants exempt (`__JS_AtomIsConst`).
- **The GC writes the mark bit** in the same header during cycle collection, for functions and other GC objects.
- **Atoms are hash-chained** through `JSString.hash_next`, written on insert and removal. A string can be turned into an atom in place (`atom_type`, `hash`). `first_weak_ref` is written when a symbol is used as a weak key.
- **Bytecode is written once at load:** every atom operand is rewritten from the file's index to this runtime's atom (`JS_ReadFunctionBytecode`). The lazy fork also writes the function header when it loads or evicts a body.
- **Inline caches:** none in this version. `JS_READ_OBJ_ROM_DATA` is 0 and documented as "obsolete, broken by ICs": upstream QuickJS-ng once had inline caches that patched the bytecode at run time, which made read-only bytecode impossible, and the flag was dropped with them. Without ICs the remaining writers are the load-time atom rewrite, the refcounts and the GC header.

**Sizing such a patch:**
- an atom range reserved at runtime start for the store's atoms, with fixed indices, so that bytecode needs no rewrite and the atoms need no refcount (like the predefined atoms);
- the hash chains of those atoms built into the flash image;
- immortal function and string objects whose header stays in RAM or is never written: a flag test in the dup and free paths, which are the hottest code in the interpreter.

It is weeks of fork work for at most about 2 MB.

### Dropping quiet data to SD (the data twin of lazy functions)

**Peak.** The heap at rest is the peak: at 35 MB, 33.9 MB at load against 33.7 MB at rest. Without the shim the largest structure, the time-zone table, is built in one JS run: `response.json()` followed by `__addTZData`'s unpacking, one job. The cap is hit inside that run, and nothing can be dropped between runs. With the shim no single run builds more than the translations (0.36 MB parsed in one `JSON.parse`).

**Plain-data subtrees.** With the shim, uncapped and at rest, a probe (`datacensus.js`) walked everything reachable from the global object, `<home-assistant>` and every custom element's own properties. It looked for subtrees of plain objects, arrays, strings and numbers (no functions, no other classes) in which every inner object is reached once, sized them with a 32-bit QuickJS model, and wrapped the largest in Proxies that note any read during the push and the tap.

| subtree | size | read in push or tap |
|---|---|---|
| `<home-assistant>.__resources` (translations) | 231 KB | no |
| `hass.services` | 220 KB | no |
| `hass.devices` | 70 KB | **yes** |
| `ha-state-icon` icon task data | 38 + 9 KB | no |
| `hass.translationMetadata` | 12 KB | **yes** |
| `_localizationCache` entries | a few KB | no |
| **all single-entry plain subtrees of 2 KB or more** | **0.57 MB** | 0.08 MB read, 0.49 MB not |

- **The probe reached 16 200 of about 76 000 objects.** The rest are module-level and closure state that JavaScript cannot enumerate: Lit's template caches, the icon packs (0.6 MB, held in `ha-icon`'s module map) and HA's connection collections.
- **`hass.states` is not a candidate.** Its entity objects are shared by many elements (more than one entry edge), and HA replaces them on every push.
- **So the visible candidates for "drop to SD, reload on touch" are about 0.5 MB, plus the 0.6 MB of icon packs** that an IndexedDB would release anyway. A native census inside QuickJS would be needed to see the module-level rest. At this size the lever is small against the 1.5–2 MB of the levers above.

**Placeholders without touching the interpreter's fast paths.**
- `JS_GetPropertyInternal` first looks up the object's own shape (`find_own_property`). Only if the property is missing and the object has `is_exotic` set does it consult the class's exotic hooks (`get_property` or `get_own_property`, and likewise for set, has, delete and own keys). For fast arrays it takes the `fast_array` branch first. A placeholder class with exotic hooks and an empty shape would therefore intercept every access without changing the fast paths.
- **The catch is identity:**
  - references held elsewhere point at the original object, so dropping it means turning that object into a placeholder in place (class id, shape and `is_exotic`) and back on reload. That is internal C in the fork, not reachable through the API;
  - arrays lose `Array.isArray` and their `length` semantics while dropped, unless the placeholder keeps the array class.
