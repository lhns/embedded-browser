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

  The stub harness measured 38.9 MB of JS heap at rest. That figure carried its JS stub DOM and 5.3 MB of fixtures, so the real host holds about 15 MB more of HA's own JS state. The cause is not traced (see [open items](#open)).
- **Time on the host, 64-bit:**
  - start-up 3.9–5.5 s of work, of which 1.1–1.4 s compile;
  - a state push 35–39 ms;
  - the toggle handler 2–9 ms, then 32–76 ms to render the reply.

  On the P4 by the docs' factor that is about 45–125 s, 0.4–0.9 s, and 25–210 ms plus 0.4–1.7 s.
- **Uncapped upper bound, not a fit test.** These runs raised the heap limits, so lazy eviction (above half the limit) and GC pacing (near it) never ran. Against the 24 MB working figure the uncapped gap is **about 31 MB** (2.3×) on the Overview and 26 MB on the Lights panel. [Capped fit and heap census](#capped-fit-and-heap-census) measures it under a cap.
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
| `js_heap` | 1.5 MB | 200 MB | the 5 MB of module sources alone pass it |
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

- **Against the stub harness:** the harness's 38.9 MB at rest held its JS stub DOM (about 2.3 MB of nodes) and 5.28 MB of fixtures, so HA's own share was about 31 MB. The real host holds 46.0 MB with a native DOM, about 15 MB more.
- The blobs are the same and the functions read are similar, so the difference is data: objects, arrays and strings.
- 111 000 arrays and 215 000 objects for a page of 2 885 wrapped nodes point at state built per state or per template part, not at the DOM bindings. This was not traced further (open item 1).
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
| the JS heap | 46 MB at 32-bit, the binding problem | first trace it (open item 1, days); no known engine lever closes 20+ MB |
| start-up time | 45–126 s on the P4 estimate | bytecode cache (1–2 weeks) saves the compile only (13–32 s) |
| password masking | `type=password` shows its text (every site) | days, in the engine (Blitz fork) |
| user agent | default UA gets the broken ES5 build | owner decision; hours |
| `Worker` | the markdown card | weeks; not needed for the dashboard |
| `indexedDB` | HA's caches; it carries on without | weeks; not needed |
| `MutationObserver`, `ResizeObserver` | stubs; the dashboard rendered without them | about 1 week each (home-assistant-real.md) |
| JS stack | 256 KB overflowed on the host build; 512 KB was enough | measure on the P4 (QEMU) with the module graph; days |

## Proposed roadmap nodes

Not added to the tree here; for the owner or the coordinator.

1. **`js-ha-real-heap-census`** (host, days): attribute the real host's JS heap by constructor and retainer (QuickJS object walk or a heap snapshot), to find the about 15 MB the real host holds over the harness. Unblocks any decision on the real frontend.
2. **`js-decide-user-agent`** (owner): which `navigator.userAgent` the browser reports.
3. **`eng-password-masking`** (engine, days): mask `type=password` inputs.
4. **`js-p4-stack-ha`** (P4, QEMU): the JS stack HA's chunk graph needs on the device.
5. **This gate itself** (no node existed for it): done with this doc. Outcome: renders with the shim; uncapped upper bound 54.9 MB against 24 MB at 32-bit, start-up 45–126 s (capped fit below).

## Open

1. Why the real host's JS heap is about 15 MB above the harness. The harness and the host ran the same code against the same instance. Candidates: per-node state that the stub's lighter nodes never got (Lit parts, listeners), the 25 s of timers and subscriptions the host ran against the harness's 10 s of virtual time, and the shim's styles and wrappers.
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
