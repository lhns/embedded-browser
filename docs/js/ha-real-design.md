# Home Assistant's real frontend on the P4 (design)

Owner decision (2026-12-02): go all in on running Home Assistant's real frontend on the ESP32-P4, not the S3. No proxy and no remote server. The memory budget goes up to what is really free on the P4: 24 MB of the 32 is the working hypothesis, pending the firmware-truth measurement (PR #82). Date: 2026-12-02. ADRs: [0016](../adr/0016-home-assistant-real-frontend-on-the-p4.md) (the route) and [0017](../adr/0017-shadow-dom-in-the-blitz-fork.md) (Shadow DOM), both Proposed.

**Inputs:**
- the measurements, [home-assistant-real.md](home-assistant-real.md) (PR #88);
- the HA-lite design, `docs/js/home-assistant.md` on branch `ha-design` (PR #84);
- the J2 design, [j2-design.md](j2-design.md);
- the heap plan, [docs/m1/heap.md](../m1/heap.md), and the cut, [docs/m1/truncate.md](../m1/truncate.md);
- ADRs 0004, 0009, 0010, 0011, 0013, 0014 and 0015.

HA-lite stays in `testpages/js/ha-lite/` as a test fixture only: a small Lovelace client the J2 host already runs.

## Short answer

- **Integrate first.** Get a lean HA bundle rendering in the real J2 host on the PC by the cheapest means for every wall. Then replace each cheap means in the order its measured cost dictates. The walls are not built in parallel up front.
- **No ES module loader.** We build the lean bundle ourselves from HA's source (Apache-2.0) as classic scripts.
  - First as one file; gate G0 checks that the inlined graph is small enough.
  - Otherwise as JSONP chunks through script-inserted `<script>`, which J2 needs anyway.
- **Shadow DOM goes in the Blitz fork (ADR 0017),** not into a light-DOM build transform.
  - The engine work starts from the model of upstream Blitz PR 892, which is open and unreviewed. We read it and port it; we don't contact upstream.
  - Stylesheets are shared through constructable sheets: one parse per component sheet, and one Stylo `CascadeData` per distinct sheet list, not one per shadow root.
- **The bundle ships with the firmware, on flash.** It sits in a flash data partition as precompiled bytecode, built in the same CI run as the firmware, and is served under HA's origin by a `Net` layer (an "app mount").
  - That removes the cold compile and the SD bytecode cache from the HA path, and keeps the same-origin rule unchanged.
  - Whether the bundle lives on the device or in HA's `/local/` is owner question 1.
- **An HA profile for the P4 only.** It is behind cargo features that the S3 never turns on, and it sets:
  - `page_heap` derived from the measured free PSRAM;
  - time budgets;
  - a one-screen strip cache and a 1 MiB stream bound;
  - its own heap-cap tier, and ledger weights for shadow trees.

  Defaults do not change.
- **The HA version is a build parameter:** one file pins HA core, the frontend tag and the test image digest. The CI bundle build, the `eb-ha` test container and the firmware all read it.
- **Gates:** G0 (the bundle's shape), G1 (integrated: memory and time on the host at 32-bit), G2 (after the first replacements: the lazy fork and native `Intl`, go or not), G3 (P4 hardware).

## 1. Integration plan and order

The plan has three phases. Each ends at a gate.

**Phase 0, integrate by the cheapest means (about 4–5 weeks, up to 4 builders):**

| wall | cheapest means in phase 0 | replaced in phase 1 by |
|---|---|---|
| modules | one classic script, code splitting off (`LimitChunkCountPlugin` with one chunk) | JSONP chunks, only if G0 or G1 shows the single script is too large |
| custom elements | native registry and reactions in the J2 host; the real thing from the start, since no shim works without `MutationObserver` | — |
| `ElementInternals` | storage only (form value, validity flags, `states`) | `:state()` matching and form participation |
| Shadow DOM | a host shim: `attachShadow` returns a `display: contents` element appended to the host; styles go to the document unscoped; slots are not distributed | the engine (ADR 0017) |
| stylesheets | `adoptedStyleSheets` becomes one document `<style>` per distinct sheet | constructable sheets in the fork, shared parsed contents |
| `Intl` | HA's formatjs polyfills, as shipped | a native English subset |
| SVG icons | not drawn (blank boxes) | a path-only painter |
| `ResizeObserver` and `MutationObserver` | J2's logging stubs | native observers |
| code RAM | eager, compiled from source on the PC | precompiled bytecode, then the lazy fork if G2 needs it |
| stream bound | raised by the HA profile (configurable bound) | — |
| memory and time | a measuring configuration with no caps (`page_heap` 64 MiB on the host, the heap-cap gate in report mode), so the eager bundle runs at all | the HA profile's limits, enforced once the levers G2 picks have landed |

**The phase 0 deliverable:**
- the lean bundle renders the default dashboard in the simulator against `eb-ha`, and one light toggle round-trips;
- the same runs in replay (`FixtureNet` with fixtures recorded from `eb-ha`) under wasm32.

It reports:
- code RAM, live data and the page ledger at 32-bit;
- host times for load, first render and the toggle;
- the J2 stub log, every unsupported name the bundle touches. It replaces the walls that #88 took from Chrome and the permissive M0 stub.

**Phase 1, replace (about 8–12 weeks, at most 4 builders at once):** Shadow DOM and constructable sheets in the fork, then shadow-aware host bindings; observers; SVG paths; precompiled bytecode in flash. Then gate G2 decides the lazy fork and native `Intl` by the gap left.

**Phase 2, the P4:** the HA profile on hardware, the firmware-truth free heap, real times, GC pauses and flash. Gate G3.

**Why this order:**
- Live data is the number that decides the route (#88), and only an integrated run measures it.
- Shadow DOM is the largest wall, but its memory effect is small (53 shared sheets), so the shim is enough to measure everything else first.
- The lazy fork and native `Intl` only change RAM, so they wait for a measured gap.

## 2. Per wall: decision and interfaces

### 2.1 Modules

**Decision: no ES module loader.** We build our own lean entrypoint as classic scripts. J2's "no modules" (ADR 0011) stands.

- **The entrypoint** (`tools/ha-lean/src/eb-main.ts`, about 150 lines, modelled on the Cast receiver's `hc-main` and `hc-lovelace`, #88 section 6):
  - `HassElement` with HA's own `getAuth`, the tokens kept in `localStorage` as `hassTokens` (HA's format);
  - **login:** when there are no tokens, a plain-DOM form runs HA's login flow (`/auth/login_flow`, then `/auth/token`). It is HA-lite's code, already run against `eb-ha` in #84. HA's own `authorize` entry is a second Lit app and is not built;
  - one Lovelace view: the stored dashboard, or `home`;
  - no Cast, no sidebar, no app shell, no editors and no `Worker`s (HA's sort worker is replaced by a synchronous call).
- **The build:** HA's own `build-scripts/rspack.cjs` with an overlay.
  - `latestBuild` keeps the modern browserslist (no ES5 transpile).
  - `output.module = false` (HA sets `module: latestBuild`), so the output is classic scripts.
  - Phase 0 adds `rspack.optimize.LimitChunkCountPlugin({ maxChunks: 1 })`, so every `import()` is inlined into one file.
  - `import.meta` use outside the demo embed is checked by the build. It must be replaced at build time.
- **Gate G0 (the shape of the single file):**
  - **Measured:** source bytes, function count and eager code RAM at 32-bit (`ha_real code`), against #88's stock figures (4.30 MiB of source, 10.90 MiB eager).
  - **The risk:** Lovelace reaches every card type, the more-info dialogs and the card editors through `import()`, and QuickJS compiles all of it eagerly.
  - **One file** if its source is at most about 5 MiB and its eager code at most about 12 MiB (the stock figures plus 10 %).
  - **Otherwise JSONP:** async chunks with `chunkFormat: 'array-push'` and `chunkLoading: 'jsonp'`. rspack's runtime then inserts `<script src>` elements.
- **J2 then needs script-inserted scripts.** This is the phase 3 item already listed in j2-design section 5:
  - a `<script src>` inserted by JS is fetched (through the app mount or `Net`), run once, then fires `load` or `error`;
  - an inline script inserted by JS runs at insertion.

  This is still no module loader: chunks register through rspack's `self.webpackChunk` array.
- **Custom cards stay out:** they are ES modules loaded at run time from HA (`/local/`, `/hacsfiles/`), so they would bring a loader back. Non-goal for now; owner question 4.

### 2.2 Custom elements and `ElementInternals`

**Decision: native in the J2 host.** This is engine-free Rust and a thin glue layer, the J2 pattern. HA's scoped-registry polyfill (12 KiB executed) runs on top, unchanged.

- **The registry** (host state, per document):
  - `define(name, ctor, { extends })`, `get`, `whenDefined`, `upgrade`;
  - each definition holds the constructor, `observedAttributes`, the four callbacks and `formAssociated`;
  - customized built-ins (`extends`) are logged and refused.
- **Upgrades:** when an element is created through `createElement`, the fragment parser (`innerHTML`), `cloneNode`, `importNode` or template instantiation, and when it is inserted into a document or shadow tree. `define` upgrades the existing matching elements of the document, shadow trees included.
- **Reactions:** an element queue per bound DOM call (the spec's `[CEReactions]`), run before the call returns to JS. Callbacks run inside the entry's interrupt budget.
- **Also needed by Lit and HA** (the J2 host lacks them today): `document.createTreeWalker` (Lit walks every template instance with it), `document.importNode`, `Node.getRootNode({ composed })`, `Event.composedPath`.
- **`ElementInternals`** (`attachInternals`): `setFormValue`, `setValidity`, `validity`, `willValidate`, `checkValidity` and `reportValidity`, plus `states` (a `CustomStateSet`). The ARIA members are stored only.
  - `:state()` is parsed by Stylo 0.24 in Servo mode (`NonTSPseudoClass::CustomState`). The fork matches it from the element's state set, a small patch with E1. HA's web components (webawesome) style with `:host(:state(...))`.
- **Facade:** no new core calls for the registry. The host makes wrappers on first access (`wrap_node`), so it does not see parser-made or cloned elements by itself. After `parse_fragment`, `set_inner_html`, `clone_node` and each insertion, it walks the new subtree through the facade's reads and upgrades the elements whose names are defined. The walk is bounded by the subtree; a page with no definitions skips it.
- **Heap:** per-element state is JS, inside live data. The registry is counted by definitions (at most 1 024).

### 2.3 Shadow DOM (ADR 0017)

**Decision: Shadow DOM in our Blitz fork,** behind a `shadow-dom` feature of `blitz-dom` that the S3 does not turn on. A light-DOM build transform is rejected.

**Why not the transform:**
- **Upkeep per HA release.** Lit does not distribute light children into a light-DOM template. So every slotting component (`ha-card`, the tiles, the lists, webawesome's controls) needs a hand change. Its CSS (757 `:host`, 156 `::slotted`, 108 `::part` in the loaded chunks) needs a rewrite, and both repeat every month.
- **Stylesheets.** With `createRenderRoot() { return this }`, Lit adopts no styles at all. The transform would have to hoist 617 component rules into the document and scope them by prefixing. That changes specificity and lets a component's rules match its nested components' internals. The document stylist would also match every rule against all 4 444 nodes, without the per-root filtering that shadow scoping gives.
- **Scope.** Custom cards, and any page outside HA with web components, still meet real shadow roots.

**Upstream state** (read only, no contact; DioxusLabs/blitz at `af350c0a`, 2026-12-02):
- Main still stubs every hook: `TShadowRoot::host` and `style_data` are `todo!()`, and `shadow_root` and `containing_shadow` return `None`.
- **Open PR 892**, "Shadow DOM: shadow trees, slots and scoped styles" (+787 −159, 3 commits, last updated 2026-11-16):
  - no maintainer review; one outside comment;
  - based on Blitz 0.3.0-beta.2 with Stylo 0.21, 403 commits behind our fork base (beta.6, Stylo 0.24). So it is a port, not a cherry-pick.
- **Its model, which we adopt:**
  - `Node::children` stays the light tree, and the composed (flat) tree is a view, `composed_children()`. A host yields its shadow root's children, a slot yields its assigned nodes (or its own children as fallback), any other node yields `children`.
  - Style traversal and box construction walk the composed view, so layout, paint and hit testing follow.
  - A shadow root is an element-kind node `shadow-root` flagged `IS_SHADOW_ROOT`, with `display: contents`. Its `parent` is the host, but it is not among the host's `children`.
  - Each root owns a Stylo `AuthorStyles`. Slot assignment is refreshed before style resolution.
  - Damage under a root goes to the host's box.
- **What the PR does not do,** which we add:
  - `::slotted()`;
  - `::part` and `exportparts`;
  - closed mode;
  - constructable stylesheets;
  - event retargeting, which is ours to do in the J2 host anyway.
- **Its one new WPT crash,** `css/css-cascade/scope-shadow-sharing.html`, is on the shared-cascade path we rely on. Chunk E1 reproduces it first.

**Stylesheets: what Lit does, and how we share them:**
- **Lit's choice** (`@lit/reactive-element` `css-tag.ts`): it adopts sheets only if `ShadowRoot` exists, `'adoptedStyleSheets' in Document.prototype` and `'replace' in CSSStyleSheet.prototype`.
  - **Otherwise** `adoptStyles` appends one `<style>` per style per shadow root, with the CSS text. Each of the 258 roots would then parse its component's rules again, and get its own `StylesheetContents` and its own `CascadeData`.
  - **With adoption,** each `CSSResult` makes one `CSSStyleSheet` (`replaceSync`), cached on the result, and every instance adopts the same object. That is the 53 shared sheets #88 counted in Chrome.
- **Stylo's sharing:** `Stylist::author_data_cache` keys a `CascadeData` on the list of `StylesheetContents` pointers (pointer identity, `StylesheetContentsPtr`). Roots that adopt the same sheet objects in the same order share one `CascadeData`. `remove_unique_author_data_cache_entries` drops entries no root uses, so teardown is ours to call after a sweep.
- **So the fork implements constructable sheets** (chunk E2):
  - `CSSStyleSheet` holds an `Arc<Stylesheet>`, parsed once by `replaceSync` or `replace`;
  - `adoptedStyleSheets` on a shadow root or the document sets that root's `AuthorStyles` (or the document's author sheets) to those `Arc`s.
- **Interned `<style>` contents,** a backstop for the 63 `<style>` rules and for any library that takes the `<style>` path: a `<style>` in a shadow tree whose text hashes equal to a live sheet's reuses that sheet's `Arc<StylesheetContents>`. The key is a SipHash of the text plus its length; on a hit the text is compared.
- **Phase 0's spike measures the difference** (E0, below), on PR 892's own base (upstream Blitz at its head, built locally, read only).
  - **The page:** a synthetic one of 250 hosts in about 50 component kinds, each kind with about 12 rules.
  - **Compared:** one `<style>` per root, against roots that share one parsed sheet by `Arc`, in parse time, restyle time and heap.
  - **Also:** it reproduces the WPT crash, or not.

**Interfaces:**
- **Blitz fork:** `DocumentMutator::attach_shadow(host, mode) -> NodeId`, `Node::shadow_root`, `Node::composed_children()`, slot state (`assigned_nodes`, `assigned_slot`), per-root `AuthorStyles`, constructable sheet handles, and the Stylo hooks (`TShadowRoot`, `as_shadow_root`, `shadow_root`, `containing_shadow`, `containing_shadow_host`, `traversal_parent`, `slotted_nodes`, `assigned_slot`, `each_custom_state`, `has_part_attr`, `exports_any_part`).
- **Core `Dom` facade** (no Blitz types, ADR 0011):
  - `attach_shadow(host, ShadowMode) -> NodeHandle`, `shadow_root(host)`, `shadow_host(root)`;
  - `assigned_nodes(slot, flatten)`;
  - `sheet_new() -> SheetHandle`, `sheet_replace(SheetHandle, &str) -> Result<(), DomError>`, `adopt_sheets(scope, &[SheetHandle])`.
- **J2 host:** `Element.attachShadow`, `shadowRoot`, `ShadowRoot` (a `DocumentFragment` with `host`, `mode`, `adoptedStyleSheets`, `innerHTML`, `getElementById`, `querySelector`), `HTMLSlotElement.assignedNodes` and `assignedElements`, `slotchange`, `CSSStyleSheet` (constructor, `replaceSync`, `replace`, `cssRules.length`), and `Document.adoptedStyleSheets`.
- **Events:** the path runs through the composed tree. `composed: false` stops at the root; `target` is retargeted per listener scope; `composedPath()` follows the mode.

**Every tree walk declares its tree** (the hard-to-reverse part on our side, checked in review of E1 and H1):

| walk | tree |
|---|---|
| Stylo traversal, box construction, layout, paint, hit testing | composed |
| event path | composed, retargeted |
| `querySelector*`, `getElementById`, `children`, `textContent`, `innerHTML` serialisation | light, within the scope it is called on |
| cut marks (`fit_page`, `data-shown`), the ledger, the facade's `settle` recount | light plus shadow (every node in the document, each once) |
| detached sweep, wrapper anchors (`gc_mark`) | light plus shadow: a shadow root belongs to its host's anchor |
| damage | composed upward: a change under a root damages the host's box |
| custom element upgrades on `define` | light plus shadow |

**Gates on E1 and E2:**
- the goldens bit for bit with the feature on (ADR 0015 exact tier), host and S3 QEMU (the feature off there);
- PR 892's own `shadow` tests, ported;
- the WPT `css/css-scoping` and `shadow-dom` subsets PR 892 lists, run locally as a report.

### 2.4 `Intl`

**Decision: polyfills in phase 0, then a native English subset in Rust** if G2 shows the gap needs it. Time-zone rules sit in a flash data partition, not on SD.

- **Phase 0:** HA's formatjs polyfills, as the lean build includes them. #88: 1.46 MiB of eager code, plus 1.32 MiB of parsed time-zone data in live data.
- **Native (chunk I1):** `Intl.DateTimeFormat` (with `timeZone`, `formatToParts`, `formatRange`), `NumberFormat`, `PluralRules`, `RelativeTimeFormat`, `ListFormat`, `DisplayNames`, `Locale` and `Collator`, English only, from hand-written data. No icu4x: its compiled data costs 1–2 MB of flash, and the P4's real image is already over 8 MiB (#82).
- **The lean build drops HA's polyfill loader,** so formatjs's `shouldPolyfill` probes never run. The native subset only has to be right for what HA calls, not pass formatjs's checks.
- **Time zones:**
  - TZif files (IANA, slim) in the flash data partition that holds the bundle, mapped and not on the heap (ADR 0010: data like ICU data stays in flash);
  - the zone is HA's configured time zone (`get_config`);
  - all zones slim are a few hundred KB of flash; the zone list `@vvo/tzdb` that HA ships as code stays in the bundle.
- **Locales other than English** are owner question 5.
- **What it saves (estimate):** about 1.5–2.8 MiB of heap: the polyfill code, lazily or eagerly, plus the parsed zone data.

### 2.5 Inline SVG path icons

**Decision: a path-only painter in the fork's `blitz-paint`,** behind a `svg-path` feature. Blitz's full `svg` (usvg) stays off.

- **Scope:**
  - `<svg viewBox>` with `<path d>` and `<g>` children;
  - `fill` (from `currentColor` or the attribute), `fill-rule`, `transform` on `g`;
  - everything else in an `<svg>` is ignored and logged once.
  - That covers `ha-svg-icon` (MDI paths) and webawesome's icons.
- **How:** kurbo parses `d` (`BezPath::from_svg`), and vello_cpu fills it at the element's content box, scaled from `viewBox`. No new dependency.
- **The DOM:** `<svg>` subtrees are parsed into the tree. With Blitz's `svg` off, what box `<svg>` gets today is not checked. S1 makes it a replaced box of its CSS size (`ha-svg-icon` sets 24×24) and paints into it.
- **Gate:** goldens unchanged without SVG on the page; a new icon golden.

### 2.6 `ResizeObserver` and `MutationObserver`

**Decision: native in the J2 host.**

- **`ResizeObserver`:**
  - **Core hook:** `ScriptHost::after_layout(&dyn Dom)`. The core calls it after each layout that ran with observers present.
  - **Delivery:** the host compares each observed element's last content and border box sizes (from the last layout: the facade has `Dom::border_box`; H2 adds `Dom::content_box`) and queues the entries. They are delivered in one JS entry before the next paint, in spec depth order. Notifications past the depth limit fire the spec's loop error.
  - **Bounds:** observations are bounded by count (at most 4 096).
- **`MutationObserver`:**
  - **Records:** made by the facade's mutation paths, which the host already sees: `childList`, `attributes` with `attributeFilter`, `characterData`, `subtree`, `oldValue`.
  - **Delivery:** at the microtask checkpoint after the entry.
  - **Bounds:** at most 4 096 records pending per observer; past that it drops records and logs once.
- **Heap:** records are JS objects in live data; the host keeps only node handles.

### 2.7 Bytecode: precompiled in flash instead of the SD cache

**Decision: for the HA bundle, precompiled stripped bytecode in a flash data partition, built with the firmware.** The SD bytecode cache of j2-design section 7 is not on the HA path. It stays the design for ordinary pages, and the fallback if owner question 1 picks `/local/`.

- **Why:**
  - #88's cold compile is 11–22 s on the P4, against J2's 5 s budget.
  - The SD cache needs a per-device MAC, so it cannot be filled ahead, and it costs that compile once per bundle version per device.
  - A flash partition written with the firmware has the firmware's trust (OTA and flashing), so it needs no MAC, and it is mapped rather than read.
- **The partition image (`ha-bundle`):**
  - **Header:** magic `EBHA`, format version, a **bytecode id**, the frontend tag, the core version it was built for, and a SHA-256 of the payload (a corruption check, not a security one).
  - **Payload:** the bytecode of each script; the static files (`index.html`, translations, icon packs used); the TZif files.
- **Building it:** the bytecode is written by a host tool built from the same rquickjs-sys and QuickJS flags as the firmware, at 32-bit (wasm32-wasip1, as the heap gate).
  - **The bytecode id** is narrower than j2-design section 7's build id, which includes the target triple and the git hash, so a blob written on wasm32 could never match it. It covers what the bytecode format depends on:
    - the QuickJS-ng and rquickjs-sys versions;
    - QuickJS's `BC_VERSION`;
    - the C flags that change the engine's objects;
    - pointer width and byte order;
    - the lazy fork's revision, if patched.
  - **Check at boot:** the header's bytecode id against the firmware's. A mismatch makes the app mount refuse the bundle, and the page shows a "bundle does not match this firmware" note.
  - **Risk:** whether QuickJS-ng bytecode written on wasm32 loads and runs on RISC-V. Both are 32-bit little-endian, and `JS_WriteObject` writes atoms as strings. Chunk C5 checks it in P4 QEMU in phase 0, because the partition and the lazy fork rest on it.
  - **If it fails:** the device compiles the source from the partition once per bundle version, and keeps the bytecode in the SD cache of j2-design section 7 (device MAC). That is a cold load of an estimated 11–22 s, once.
- **The app mount** (core, `ha-profile` feature) is a `Net` layer outside the cache, like `RouteNet`:
  - **What it serves:** for one configured origin and path prefix, `http://<ha>:8123/eb-ha/<frontend tag>/`, it answers GETs from the partition.
  - **What passes:** every other URL on that origin (the WebSocket, `/api`, `/auth`) goes to the network unchanged.
  - **Origin:** the page's origin is HA's, so the same-origin rule (j2-design section 6) is untouched.
  - **Bytecode:** a script whose bytes come from the mount carries its bytecode handle, and the host loads it with `Engine::from_bytecode`. Its `unsafe` contract holds: the bytes come from this build, checked by bytecode id.
- **Flash:** an estimated 4–6 MiB for the partition. #88: stripped bytecode is 5.29 MiB for the stock graph, less for a lean one.
  - **The board** (`boards/p4-function-ev/partitions.csv`): 16 MB of flash, a 14 MB factory app slot with no OTA, and 1.9 MB of `storage`. The real image is 8.58 MB (#82).
  - **So it fits** with the factory slot cut to about 9.5 MB, but then there is no room for OTA slots.
  - **If OTA is wanted:** the partition moves to SD, with a signature checked at install (a new dependency) or the device MAC after a first verified copy.
  - Flash layout is owner question 3.

### 2.8 Lazy-function QuickJS fork

**Decision: built only if gate G2 shows that code RAM is still the gap.** It goes in `lhns/quickjs-ng`, patched through `rquickjs-sys` in the P4 and root manifests only. Its estimated saving is 6.5–6.7 MiB against eager (#88 section 5).

- **Interface:** `JS_ReadObject2(ctx, buf, len, JS_READ_OBJ_LAZY, &JSLazySource)`, where `JSLazySource` is `{ base: *const u8, len }`, the mapped partition.
  - A not-yet-run function stays in its parent's constant pool as a placeholder: offset, length and an atom-remap index, about 16 B.
  - `OP_fclosure` on a placeholder reads and instantiates the function from `base`.
  - The atom table of the blob stays in RAM (4 B per atom).
- **Source of the bodies:** mapped flash. They are read in place, with no SD reads and no MAC per function (firmware trust, section 2.7).
- **Behaviour:** none. The first call of a function pays its read; a bytecode error on first call is an internal error of the build, not a page error.
- **Upkeep:** a QuickJS fork, bumped like the Blitz fork (ADR 0009 rule).

### 2.9 The stream bound

**Decision: the bound becomes a limit, 1 MiB in the HA profile.** Today it is 64 KB in three places: `STREAM_QUEUE` in the J2 host, and `MAX_MESSAGE` and `QUEUE_LIMIT` in EspNet. The default stays at 64 KB.

- **Why 1 MiB:** start-up frames measured at 155 KB and 69 KB with `coalesce_messages` (#88), and replies grow with entities. A 1 000-entity install's registries are estimated at a few hundred KB.
- **The lean build keeps `coalesce_messages`:** fewer, larger messages cost less per message.
- **Interfaces:** `Limits::stream_bytes` (core; the host's queue reads it) and `EspNetConfig::max_message` and `queue_limit` (board).
- **Budget:** the bound is transient, outside `page_heap`, and counted in the profile's table (section 3). The scripts' claim (j2-design section 16) also keeps two copies of the longest string that crossed the facade as slack. A 1 MiB message can cost up to 2 MiB of slack inside `page_heap` while it is the longest; the measured replies keep it near 0.3 MiB.

## 3. The HA profile (P4 only)

A board-level profile, never the default. Everything is behind the cargo features below, all off on the S3, which has about 95 KB of flash left.

- **Features:**
  - `embedded-browser/ha-profile`: `Limits::p4_ha(free)`, the app mount, `stream_bytes`;
  - `embedded-browser-js/web-components`: custom elements, Shadow DOM bindings, observers, `ElementInternals`, script-inserted scripts, `createTreeWalker` and `importNode`;
  - `embedded-browser-js/intl`: native `Intl`;
  - `blitz-dom/shadow-dom` and `blitz-paint/svg-path` (fork);
  - the QuickJS fork, patched in the P4 and root manifests only.
- **The profile's config:**
  - which origins it applies to (`Config::app_profile: Option<(Origin, Profile)>`);
  - pages of other origins get the default limits.

**Budget.** `F` is the PSRAM free for engine, strips and JS after framebuffers, stacks, network and IDF. #82 estimates 29.6 MiB from the map; the working hypothesis keeps 24 MiB of it, which leaves about 19 % for fragmentation. `page_heap` is derived last:

| item | MiB | note |
|---|---|---|
| `F` (hypothesis) | 24.0 | from firmware truth, a parameter |
| engine fixed | −2.0 | as today |
| strip cache, one screen at 1024x600 (`strip_margin` 0) | −1.25 | the app barely scrolls; today's default is 3.63 |
| on-screen keyboard while shown | −0.72 | the login and any text field |
| margin for shapes the fit has not seen | −1.0 | as today |
| stream bound in flight | −1.0 | section 2.9 |
| fetch bodies in flight (512 KB today, the profile allows 1 MiB: icon packs, translations) | −1.0 | |
| **`page_heap` (page ledger plus live JS, shared as J2's amendment)** | **17.0** | |

What has to fit in that `page_heap`, from #88 and this design:

| term | MiB |
|---|---|
| the page ledger (lean, whitespace stripped) | about 2.8, refit in L1 |
| JS code, lean, eager from bytecode | about 8–10 (G0 measures it) |
| JS code, lean, with the lazy fork | about 3.4 |
| `Intl` polyfills: eager code, parsed zone data | about 1.5, about 1.3 (0 with native `Intl`) |
| live data | 7.2–13.7 (G1 measures it in the J2 host) |
| `js_slack` and the long-string slack | about 1.0 + 0.3 |

- **The eager lean route does not fit at 17 MiB** at any measured live data: page, code, polyfills and slack alone come to about 15–17 MiB.
- **The lazy fork with native `Intl`** fits from 7.2 up to about 9.5 MiB of live data; past that, nothing does.
- **Each MiB more of `F`** from firmware truth (#82 estimates up to 29.6) raises that ceiling by one.

So at `F` = 24 both levers are expected to be needed, unless G0 measures the lean code well below the estimate. G1 decides whether the route can fit at all; G2 confirms which levers are built.

**Other limits in the profile (defaults in brackets):**
- `script_bytes` 8 MiB (the single-file bundle; the default is per script);
- the total script source cap 8 MiB;
- requests in flight 16;
- streams 4 (HA uses one WebSocket);
- `dom_nodes` 16 384;
- `localStorage` 256 KB per origin (HA keeps tokens and some settings).

**Time budgets:**

| budget | default | HA profile | why |
|---|---|---|---|
| JS time per page load | 5 s | 20 s | the first render runs the whole app start |
| per script | 2 s | 20 s | one script is the whole bundle |
| interrupt per entry after load | J2 default | unchanged | handlers stay bounded |
| tick JS budget | 30 ms | unchanged | frames stay smooth |

**At the limit, the profile does not cut.** A cut page breaks a single-page app.
- In the HA profile the first cut runs with no hold-back for JS: the app's own document is tiny.
- **At the memory limit:**
  - DOM writes that do not fit fail as today (`RangeError`);
  - out of memory after a GC stops the scripts as J2 does;
  - the profile then shows a full-screen note, "Home Assistant ran out of memory", with a Reload button.
- **No automatic reload:** J2's rule that a reload can loop stands.

**Heap-cap tier `p4-ha`:**
- **Report only until the levers land.** Before G2's levers are built, the eager bundle does not fit (above). The tier reports from C4 on and is enforced once Q2 and I1, or whichever G2 picks, are in.
- **What it runs:** the heap-cap gate (wasm32, allocator-enforced caps) with the replay of the lean bundle against the 125- and 500-entity fixtures.
- **Caps:** the profile's `page_heap` + 2.0 for the engine, and `F` less the transient terms for the device total.
- **Where:** it runs in the CI job that builds the bundle (section 5).

**Ledger refit for shadow trees (chunk L1, after E2):**
- **New weights:** shadow root (today counted at 380 B as a node that makes nothing), `<slot>`, a Lit comment marker, the whitespace text that Lit templates leave (280 B today).
- **Sheets:** charged once per distinct sheet (by `Arc`), not per root; and one `CascadeData` per distinct sheet list.
- **How:** fitted with `measure trunc` on a synthetic shadow page and checked on the replayed dashboard, as truncate.md did.

## 4. The HA version as a build parameter

HA's frontend is tied to its core: the WebSocket messages, the registries and Lovelace's configuration change monthly.

- **`tools/ha-lean/ha.toml`** is the one source:
  - `core = "2026.11.3"`;
  - `frontend = "20261028.8"` (the `home-assistant-frontend` pin of that core release);
  - `core_image`, the image digest used by `eb-ha`.
- **Read by:**
  - the CI bundle build (it checks out the frontend at that tag);
  - the `eb-ha` container script;
  - the firmware build, which takes the partition image built for it, with the tag in its header.
- **At run time:** the entrypoint compares HA's `get_config` version with the core version it was built for.
  - A different major or minor version shows a banner, "built for HA 2026.11, server is 2026.12", and the app keeps running.
  - The panel is updated with firmware (owner question 2).
- **Bumping the pin:** edit `ha.toml`, rebuild, rerun the replay and live tests and the heap-cap tier. A bump is a roadmap node of its own.

## 5. Testing

- **HA instances:** only the `eb-ha` container: a pinned image digest, `default_config:` plus `demo:` (125 entities) and a test user made through onboarding.
  - The owner's HA is never contacted; no real token or data is committed.
  - `tools/ha-lean/eb-ha.sh` runs, onboards and removes it; #88's Rerun section is the base.
- **The bundle:** a CI job `ha-lean`:
  - checks out `home-assistant/frontend` at the pinned tag;
  - applies `tools/ha-lean/` (the entry, the rspack overlay);
  - builds with HA's toolchain (node, its package manager) and writes the bytecode and the partition image;
  - uploads them as artifacts, with HA's Apache-2.0 notice.

  The bundle and the HA sources are never committed. The job caches on `ha.toml`'s hash.
- **Fixtures:** recorded from `eb-ha` in the same job (`mk_fixtures_cdp.py`, headless Chrome). They carry HA's translations (Apache-2.0) and demo data. A 500-entity variant is generated. They stay artifacts, not committed.
- **Test layers:**
  - **Replay (CI, every PR touching the host, the fork or the profile):** the lean bundle in the J2 host against `FixtureNet`, on the host and wasm32. Checks: the dashboard's element and card counts (1 211 elements and 26 cards on 2026.11.3), a toggle's service call, and the heap-cap tier.
  - **Live (nightly or by hand):** the simulator against `eb-ha`. Login, dashboard, toggle, view tabs.
  - **Goldens:** a dashboard frame from the replay, added once Shadow DOM and SVG land (before that the shim's frame is not worth pinning).
  - **Device (G3):** P4 hardware against `eb-ha` on the test network.
- **HA-lite** (`testpages/js/ha-lite/`) stays a fixture: a second, small HA client that the J2 host runs without web components. It is kept as a regression page for the WebSocket and `localStorage` paths.

## 6. Gates

Times on the host are scaled by the P4 factor of 10–20× (docs/m1/truncate.md) until hardware exists. "MiB" is 32-bit (wasm32).

| gate | after | go | stop (back to the owner) |
|---|---|---|---|
| **G0** bundle shape | C0 | **one file** if source ≤ 5 MiB and eager code ≤ 12 MiB; otherwise **JSONP** (H3 moves into phase 0) | the chunks the dashboard loads under JSONP are no smaller than stock's 4.30 MiB: the entry pulls the app shell, so fix the entry before anything else |
| **G1** integrated | C4 | live data ≤ 9.5 + (`F` − 24) MiB at 125 entities, and the dashboard renders and toggles; load ≤ 2 s on the host (≤ 40 s P4 est., before precompiled bytecode) | live data more than 2.5 MiB over the go line (no route fits even with every lever), or the page needs an API the plan has no chunk for. In between: back to the owner with the numbers |
| **G2** levers | E2, Q1, L1 | the measured code and `Intl` terms decide: lazy fork (Q2) if code is over its share, native `Intl` (I1) if the polyfills are; both expected at `F` = 24 | the total with both levers' estimated savings is still over `page_heap` |
| **G3** hardware | D1 | firmware-truth `F` ≥ the profile's sum; warm load to first render ≤ 10 s; toggle touch→pixel p95 ≤ 300 ms; full GC at the steady heap ≤ 200 ms; no abort in a 24 h soak against `eb-ha` | any of them missed by more than 2×. Smaller misses go to fix chunks (GC threshold tuning, collection at idle) |

- **GC pause:** QuickJS has no incremental GC. Its full collection is the cycle collector; refcounting frees most garbage without it. Measured: 2.3–3.0 ms at 5 MB on x86_64, an estimated 25–100 ms on the P4. At about 12–15 MiB of heap that is an estimated 70–300 ms.
  - G3 measures it on hardware.
  - **The lever:** run the collection when `is_idle()` and raise the allocation threshold, so it rarely lands inside a touch.
  - The 100 ms touch→pixel target of J2 is kept for ordinary pages; the HA profile's target is G3's.
- **Cold load** is gone with precompiled bytecode. If owner question 1 picks `/local/`, G3 adds a cold compile ≤ 30 s, once per bundle version.

## 7. Chunks

Worker-sized, with what each needs. Up to 4 builders at once; each row says what runs in parallel. Estimates are for one builder.

| # | chunk (proposed node) | phase | needs | parallel with | size | done when |
|---|---|---|---|---|---|---|
| C0 | `ha-lean-build` | 0 | — | C1, C2 | 1 wk | `ha.toml`, `tools/ha-lean/` (entry with the login form, rspack overlay), the CI job and artifact; G0 numbers |
| C1 | `ha-eb-ha-fixtures` | 0 | — | C0, C2 | 3–5 d | `eb-ha.sh`, fixtures recorded in CI (125 and 500 entities), the replay harness against the artifact |
| C2 | `j2-web-components-basics` | 0 | — | C0, C1 | 2 wk | custom elements, `ElementInternals` storage, `createTreeWalker`, `importNode`, `composedPath`, the Shadow DOM and `adoptedStyleSheets` shims (section 1), the J2 stub log on the bundle |
| C3 | `ha-profile` | 0 | C2's feature names | after C0 starts | 1 wk | the features, `Limits::p4_ha`, `stream_bytes`, the time budgets, the app mount (from a host folder for now), the out-of-memory screen |
| C4 | `ha-integrate` | 0 | C0–C3 | — | 1 wk | the phase 0 deliverable (section 1), in the measuring configuration; **G1** |
| C5 | `ha-bytecode-probe` | 0 | — | C0–C2 | 2–3 d | bytecode written by the wasm32 tool (htmx, the J2 corpus, one bundle chunk) loads and runs in P4 QEMU with the same results; the bytecode id defined |
| E0 | `eng-shadow-spike` | 0 (time-boxed 3 d) | — | C0–C2 | 3 d | section 2.3's spike on PR 892's own base: a synthetic many-root page, per-root `<style>` against a shared sheet, the WPT crash reproduced or not |
| E1 | `eng-shadow-dom` | 1 | G1, E0 | Q1, H2, S1 | 3–5 wk | section 2.3's fork side, `::slotted`, `::part`, `:state()`, the walk table, exact goldens; ADR 0009 amendment with the pin |
| E2 | `eng-constructable-sheets` | 1 | E1 | H1 | 1–2 wk | `CSSStyleSheet`, `adoptedStyleSheets`, interned `<style>` contents, cache teardown |
| H1 | `j2-shadow-bindings` | 1 | E1 | E2 | 1–2 wk | the host side of 2.3: bindings, slots, retargeting, sweep and anchors across roots; the shim removed |
| H2 | `j2-observers` | 1 | G1 | E1, Q1, S1 | 1–2 wk | section 2.6 |
| S1 | `eng-svg-path-icons` | 1 | G1 | E1, Q1, H2 | 1 wk | section 2.5 |
| Q1 | `ha-bundle-partition` | 1 | C3, C5 | E1, H2, S1 | 1–2 wk | section 2.7: the image, the bytecode id check, bytecode through the mount, the partition table (after owner question 3) |
| L1 | `eng-ledger-shadow` | 1 | E2, H1 | — | 1 wk | section 3's refit and the `p4-ha` heap-cap tier in CI (report only); **G2** |
| H3 | `j2-script-inserted` | 1, if G0 or G1 says | C4 | any | 1 wk | section 2.1's JSONP path |
| Q2 | `js-quickjs-lazy` | 1, if G2 says | G2, Q1 | I1 | 2–4 wk | section 2.8 |
| I1 | `js-intl-native` | 1, if G2 says | G2 | Q2 | 2–3 wk | section 2.4 |
| D1 | `ha-p4-device` | 2 | L1 (and Q2 and I1 if built), fw-truth (#82) | — | 1–2 wk | the profile on P4 hardware, firmware-truth `F`, flash, times, GC, the 24 h soak; **G3** |

**Builders at once:**
- phase 0: C0, C1 and C2, with C5 and E0 (both short) beside them, then C3, then C4;
- phase 1: E1, Q1, H2 and S1, then E2 and H1, then L1;
- after G2: Q2 and I1 in parallel.

The fork chunks (E1, E2, S1) work on separate fork branches and are pinned together in one ADR 0009 amendment per landing. The pin is shared, so the fork's patches land one at a time.

**Total:** about 4–5 weeks to G1, 10–14 more to G2, plus Q2 and I1 if needed (2–4 weeks in parallel), then D1. That is in line with #88's 4–6 months for the walls.

## 8. Owner questions

1. **Where the bundle lives.** This design ships it on the device, in a flash partition, served under HA's origin. HA needs no change, and the bundle can be precompiled.
   - **The alternative:** HA's `/local/`, as HA-lite was. It needs no flash partition, but the user copies files into HA, and a cold compile happens once per version.
   - Device by default?
2. **Version drift.** When HA is upgraded, the panel runs a bundle built for the previous release, with a banner, until a firmware (or partition) update arrives. Acceptable, or must the update be same-day?
3. **P4 flash layout.** The board has 16 MB: a 14 MB factory slot (no OTA) and 1.9 MB of `storage`. The real image is 8.58 MB (#82), and this adds:
   - the web-components code, the fork's Shadow DOM and SVG paths, and native `Intl` (an estimated 0.3–0.8 MiB of app);
   - a 4–6 MiB data partition.

   The factory slot cut to about 9.5 MB fits it all, with no OTA. If OTA slots are wanted, the bundle goes to SD (section 2.7). Which one?
4. **Custom cards** (HACS and `/local/` resources) are out: they are ES modules loaded at run time. Confirm they are a non-goal, at least until G3.
5. **Locales.** English first, with HA's English translations. Other languages later, through the native `Intl` data and HA's translation files in the partition?
