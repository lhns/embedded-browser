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
- **Owner decision:** the user agent. With our default `navigator.userAgent`, HA serves its legacy ES5 build, which stops in `core.js` on the launch screen. The stock frontend needs a Chrome-like UA string. This measurement set one through a measurement-only option.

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
| `navigator.userAgent` (new option) | `Mozilla/5.0 (compatible; embedded-browser/0.0.0)` | `Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36` | HA's `isModern` test fails, and the ES5 build loads and stops (see [User agent](#user-agent)) |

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
- **Uncapped, the stock frontend is past the P4** in memory and in time, by a factor of 2 or more, with every engine wall still open. Shadow DOM in the engine will change the page (fewer shim nodes, real slots) but not the JS heap. **HA-lite (PR #84) stays the route that fits.**

## Gaps fixed

All general web platform, each covered by a test in `host/tests/gaps.rs`; no HA names anywhere.

| gap | what it broke on HA | fix |
|---|---|---|
| **`internals.states` and `element.style` shared the wrapper's `st` key** (bug) | once a component touched `states` (webawesome does), `this.style` returned the state set: `style.setProperty` "not a function" across the app | states use their own key |
| **stream queue fixed at 64 KB** | HA's 155 KB coalesced start-up frame closed the socket (1009): "Unable to connect" | `HostOptions::stream_queue` (default 64 KB, unchanged); the close is logged |
| **unhandled promise rejections were silent** | every async failure (most of HA's) vanished | QuickJS's rejection tracker. Logged as `js: unhandled rejection ...` after the jobs that could still handle it; plain objects as JSON. Uncaught errors now carry their first stack frames too |
| `crypto` missing | the login redirect (`crypto.getRandomValues` for the OAuth state) | `crypto.getRandomValues` (integer arrays, 64 KB cap) and `randomUUID`: SipHash keyed from the OS entropy through `RandomState`, over a counter (no new dependency). No `crypto.subtle` (HA falls back to no PKCE) |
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

The host side gained two public, doc-hidden calls: `HostOptions::user_agent` and `QuickJsHost::queue_eval` (was test-only), plus `memory_report` (host builds only) and `local_storage_entry`.

## User agent

HA's page decides between its modern and its ES5 build by `navigator.userAgent` (a Chrome, Firefox, Safari, Edge or Samsung version test, plus `Array.prototype.findLast`).
- **Ours does not match.** The ES5 build loads: `core` 158 KB and `app` 713 KB of transpiled code.
- It stops at once with `TypeError: not a function` in `core.js`, and the page stays on the launch screen (58 nodes).
- The modern build needs a UA string with, for example, `Chrome/140`.

Which UA the browser sends is a general web-compatibility choice, and it affects every site that sniffs. So it is an owner decision. The default is unchanged here.

## Remaining gaps

| gap | effect on HA | estimate |
|---|---|---|
| Shadow DOM in the engine: slots, scoping, retargeting, `composedPath` (ADR 0017) | card contents outside the cards; labels under buttons; the tap reaches the card instead of the icon; probably the empty first screen | 4–8 weeks (home-assistant-real.md wall (a)) |
| SVG paths | 40 blank icons | about 1 week |
| the JS heap | 44.5 MB at 32-bit at the minimal cap | traced ([census](#capped-fit-and-heap-census)): native `Intl` removes 9.55 MB, blobs on SD 7.0 MB; together still 12 MB over |
| start-up time | 45–126 s on the P4 estimate | bytecode cache (1–2 weeks) saves the compile only (13–32 s) |
| password masking | `type=password` shows its text (every site) | days, in the engine (Blitz fork) |
| user agent | default UA gets the broken ES5 build | owner decision; hours |
| `Worker` | the markdown card | weeks; not needed for the dashboard |
| `indexedDB` | HA's caches; it carries on without | weeks; not needed |
| `MutationObserver`, `ResizeObserver` | stubs; the dashboard rendered without them | about 1 week each (home-assistant-real.md) |
| JS stack | 256 KB overflowed on the host build; 512 KB was enough | measure on the P4 (QEMU) with the module graph; days |

## Proposed roadmap nodes

Not added to the tree here; for the owner or the coordinator.

1. **`js-ha-real-heap-census`** (host, days): done in [Capped fit and heap census](#capped-fit-and-heap-census): the gap is HA's `Intl` time-zone table and the stub's own share.
2. **`js-decide-user-agent`** (owner): which `navigator.userAgent` the browser reports.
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

  With all three, the page still needs about 36 MB, 12 MB over. **HA-lite stays the route.**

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
