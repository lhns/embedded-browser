# J2: a minimal DOM and web APIs for small scripts (design)

Roadmap node `js-decide-j2-design` (owner decision, done 2026-12-01), chunks `js-j2-*`. ADR: [0011](../adr/0011-script-host-on-the-dom-thread.md) (Accepted by the owner, 2026-12-01). Date: 2026-11-30, owner decisions recorded 2026-12-01. Chunk 1 (`js-j2-script-hook`, the core hook) is built; [section 11](#11-chunk-1-as-built-js-j2-script-hook-2026-12-01) lists its API and the calls made while building it. Chunk 3 (`js-j2-quickjs-host`) is built, with the S3 size probe and the stack measurements ([section 12](#12-chunk-3-as-built-js-j2-quickjs-host-2026-12-01)), and so are its leaner table-driven bindings, the pattern chunks 4 and 5 use (`js-lean`, end of section 12). Chunk 5 (`js-j2-network-apis`) is built ([section 13](#13-chunk-5-as-built-js-j2-network-apis-2026-12-01)). Chunk 4 (`js-j2-dom-bindings`) is built: [section 14](#14-chunk-4-as-built-js-j2-dom-bindings-2026-12-02). Chunk 6 (`js-j2-corpus-soak`) is built: [section 15](#15-chunk-6-as-built-js-j2-corpus-soak-2026-12-02). The network safety rules are in [section 17](#17-network-safety-as-built-net-safety-2026-12-02). Web components (custom elements, `ElementInternals`, the tree walker and a Shadow DOM shim, behind features that are off on the S3) are in [section 18](#18-web-components-as-built-js-ce-2026-12-03). ES modules and inserted scripts (feature `js-modules`) are [section 19](#19-es-modules-and-inserted-scripts-as-built-js-modules-2026-12-03). Section 7's bytecode cache is built together with lazy bodies read from the store: [section 21](#21-compiled-scripts-in-the-store-as-built-js-store-2026-12-03). The rest is design.

Inputs: ADR 0003 (single DOM thread), ADR 0004 (QuickJS-ng through rquickjs, JS on the S3 too), ADR 0009 (Blitz fork), ADR 0010 (storage); [docs/m0/js-spike-results.md](../m0/js-spike-results.md) (the API inventory), [docs/js/quickjs-emulated.md](quickjs-emulated.md) (flash, heap, the open J2 inputs), [docs/m1/truncate.md](../m1/truncate.md) ("Style, then cut").

## Goal and corpus

Scripts on small pages work on the device: the custom dashboard (`testpages/js/dashboard`), Tasmota's root page, ESPHome web_server v1 and htmx 2 (`testpages/js/*`). Targets: touch→pixel p95 ≤ 100 ms and a 24 h soak without leaks. Unsupported APIs exist as stubs that log their first use. Out of scope: modules, shadow DOM and custom elements (since built behind features for larger pages, sections 18 and 19), canvas, `Intl`, `document.write`, synchronous XHR, layout-forcing reads.

Fixed by the owner: QuickJS-ng via rquickjs is the only C; everything around it is Rust, behind a trait so a Rust engine can replace it. JS runs on the S3 too, within the 8 MiB image budget (0.35 MiB left with the engine). `Limits::page_heap` stays 9 MB of the 12 MB engine heap.

## Short answer

0. **Scripts run on every site by default** (owner, 2026-12-01). `Config::scripts` is the switch: every origin, `file:` included, unless a board restricts it to a list of origins or turns scripts off. The consequence, accepted knowingly by the owner: every page with a script, which includes most of Wikipedia, gets the 1.5 MB reservation, and shows 17–32 % less when it is cut.
1. **JS runs on the DOM thread, inside `tick()` and input dispatch** (ADR 0003). It is not a task of its own. Each JS entry has a time budget, and each tick has a JS budget.
2. **The engine seam sits above the bindings.** The core gets a `ScriptHost` trait and a `Dom` facade over `NodeHandle`, with no Blitz or engine types. `embedded-browser-js` implements the host with QuickJS. The web-API logic is engine-free Rust, and only a thin glue layer knows rquickjs. A Rust engine would replace that glue, and nothing else.
3. **Bindings:**
   - **Wrappers:** one wrapper per node, so `===` and expandos work; htmx keeps its state in `elt["htmx-internal-data"]`.
   - **Identity map:** the map from handle to wrapper is weak. What keeps a wrapper alive is its tree's anchor: the document for nodes in the document, the root's wrapper for a detached tree. The anchor and its members reference each other, so QuickJS frees a detached tree's wrappers together once nothing outside the tree reaches any of them.
   - **Listeners:** they live on the wrapper as JS data, so QuickJS's cycle collector sees them.
   - **Freeing nodes:** JS only ever detaches nodes. A sweep after each JS turn frees detached subtrees that no wrapper reaches.
4. **Scripts run once the page is styled and cut,** in tree order, all as if `defer`. Then come `DOMContentLoaded` and `load`. If the cut or the parse stop dropped any script, none runs, so a page is never left half-initialised.
5. **Memory:**
   - **Reservation:** on a page with scripts, the cut reserves `Limits::js_heap` (1.5 MB on the P4) out of `page_heap`, as a fixed amount the way it reserves for CSS. `JS_SetMemoryLimit` is set to that amount. Measured on the heap-cap pages: the ones that are cut show 17–32 % less at 7.5 MB (section 0). Accepted by the owner, 2026-12-01.
   - **Charged to the page budget:** detached nodes, and the text and attribute bytes that scripts write. Script sources waiting to run are capped in total.
   - **Rust-side state** is bounded by counts.
   - **Out of memory** (a null exception) stops the page's scripts, and the page stays as a static page.
   - **Navigation:** the context and runtime are dropped when a navigation starts, together with the old document.
6. **Network:**
   - **Requests:** fetch and XHR use `Net::fetch` through the cache, cookie and decoding layers.
   - **Same origin only:** every script request, socket and event stream must go to the page's own origin; there is no CORS. All four corpus scripts talk only to their own origin (section 6).
   - **Streams:** `Net` gets one streaming primitive for EventSource and WebSocket, with "unsupported" defaults. EventSource parsing and reconnects are host-side Rust. WebSocket framing is the adapter's job.
7. **Bytecode cache, later and only if needed:** a chunk of its own, started only if hardware numbers show that compile time matters. The design is fixed now: `BlobStore`, a keyed hash of the source, the build id and a SipHash-128 MAC under a per-device secret. `from_bytecode` is already `unsafe` on main (#36).
8. **Flash on the S3: J2 does not fit yet with the 64 KB margin.**
   - *Chunk 3* measured 102 KB of fixed host cost and 1.35 KB per member, which left 117 KB.
   - *The leaner table-driven bindings* (owner decision (d), end of section 12) cost 0.07–0.36 KB per member. With QuickJS's asserts and dump code dropped on the devices, 144 KB are left on today's main.
   - *The rest of J2* refits at 82–189 KB, so it does not fit with the margin even at the low end.
   - *Fonts:* the owner chooses an S3 font coverage (39–172 KB instead of 408 KB) before chunks 4 and 5 start.

## 0. Which pages run scripts

**Decision (owner, 2026-12-01): scripts run on every site by default.** `Config::scripts` is the switch:

```rust
pub enum ScriptPolicy {
    All,                   // default: every origin, file: pages included
    Origins(Vec<String>),  // only these origins; the entry "file:" covers local pages
    Off,                   // no page runs scripts
}
```

- **`All` (the default):** any page with a classic script or an inline `on*` handler gets a JS runtime and the reservation.
- **`Origins`** lists origins as `scheme://host[:port]` (default port left out, as `Url::origin` serialises them), for example `http://192.168.1.50` or `http://panel.local:8123`.
  - A page runs its scripts when its document URL's origin is on the list, after redirects.
  - A `file:` page has an opaque origin, so the special entry `file:` stands for every local page.
- **Off the list, or `Off`:** the page gets no JS runtime, no reservation and no host calls at all, so it behaves as a page without scripts does today. Its inline `on*` handlers do nothing.
- **Local pages:** a `file:` page's scripts request nothing: a `file:` document is an opaque origin, so no target is same-origin (changed 2026-12-08 in the desktop's review, ADR 0027: before, they could request other `file:` URLs, which let a downloaded page read the user's files). Their subresources and module imports still load local files.
- **Boards and simulator:** a board may restrict the policy in its config. The simulator gets `--scripts all|off|<origin>` (the last one repeatable).
- **The consequence, accepted knowingly by the owner:**
  - Every page with a script gets the 1.5 MB reservation, and most real pages carry scripts: Wikipedia, for one, and nearly every site.
  - Those pages are cut at 7.5 MB instead of 9 MB, so when they are cut they show 17–32 % less (table below).
  - Their scripts run too: scripts written for desktop browsers meet J2's small API surface. Unknown APIs are stubbed and logged, errors are logged, and a page whose scripts fail stays a static page.
  - A board that wants the 9 MB back for some sites restricts the policy.
- **J4** (auto mode per origin) can later choose per origin. Nothing in J2 depends on it.

**What the reservation costs:** a page that runs scripts is cut at `page_heap − js_heap` (9 − 1.5 = 7.5 MB) instead of 9 MB. Measured with `measure heap-cap-page <page> --page-heap-mb 9`, then `7.5`, on the heap-cap set plus the Wikipedia pages (host build, x86_64). The cut is computed from counts, not from the allocator. The committed `textpage` shows 87 KB at 9 MB here, the same as the wasm32 (32-bit) runs in docs/m1/truncate.md. The fetched Wikipedia pages are today's versions, so they differ a little from that doc's (Einstein 284 KB here, 291 there).

Under the default policy, every page in this table that has a script pays the 7.5 MB column; the four Wikipedia pages and HN all carry scripts.

| page | HTML KB | KB shown at 9 MB | KB shown at 7.5 MB | less shown |
|---|---|---|---|---|
| dashboard, article, links, hn-front | 8–39 | all | all | — |
| bigpage | 640 | all | all | — (some images become placeholders: engine peak 0.9 MB lower) |
| textpage | 100 | 87 | 72 | 17 % |
| Wikipedia Home automation | 317 | all | 260 | 18 % |
| Wikipedia ESP32 | 347 | 171 | 134 | 21 % |
| Wikipedia Albert Einstein | 1818 | 284 | 191 | 32 % |
| heap-cap-truncated | 1712 | 167 | 139 | 17 % |
| heap-cap-prose | 1602 | 220 | 180 | 18 % |
| heap-cap-oversized | 526 | 53 | 43 | 17 % |
| heap-cap-grid | 886 | 73 | 60 | 17 % |
| heap-cap-hidden | 703 | 146 | 122 | 17 % |
| heap-cap-inline | 270 | 77 | 64 | 17 % |
| heap-cap-cells | 79 | 14 | 12 | 17 % |
| heap-cap-pseudo | 86 | 23 | 19 | 17 % |
| heap-cap-pre (one 1.3 MB `<pre>`) | 1355 | 63 | 63 | — (the cut sits on a long-text step) |

- **Who pays:** every page that is cut loses 17–32 % of what it shows, which is about the budget's 17 % plus, on Wikipedia, the images and stylesheets that then no longer fit. Home automation goes from whole to cut.
- **Who does not:** the small pages, the corpus included (the four J2 pages are about 1–1.5 KB of HTML plus up to 52 KB of script, synthetic hosts approximating the real devices), fit either way.
- **Only when every script survives:** the table is the cost when the cut at 7.5 MB keeps all of a page's scripts. If it drops one, the page is cut at 9 MB and runs no script (section 2, step 3), so it pays nothing and gets no JS.
- **How measured:** pages fetched with `testpages/fetch.sh` (plus ESP32 and Albert Einstein) on 2026-11-30. The 7.5 MB run stands in for the reservation; it does not run any JS.

## 1. Where JS runs

**Decision: on the DOM thread, entered from the core.** There is no JS task. The reasons:
- `EventSink::dispatch` must return `default_prevented` before Blitz runs the default action, so a click handler must finish synchronously.
- Every DOM read from JS (`querySelector`, `getAttribute`, `value`) is synchronous.
- Blitz's `BaseDocument` is used through `&mut` and is not `Sync`.

On a task of its own, JS would need a lock around the document or a mirrored DOM. Both are more code, cost more memory, and add a round trip to every DOM call. htmx makes thousands of such calls per swap. The emulator bench ran JS on its own thread only because it had no DOM.

**Where the core enters JS:**

| entry | when | budget per entry |
|---|---|---|
| page scripts | the tick after the first style and cut once every script's bytes are in | 2 s per script (htmx cold on the P4: 88–176 ms) |
| event dispatch | inside `touch`, `key` and `text_input`, from Blitz's `EventHandler` (it passes `&mut dyn Document`) | 200 ms |
| timers, network and stream events, microtasks | in `tick`, after the network drain | 200 ms each; the whole tick stops starting new tasks after 30 ms, and the rest wait for the next tick |

The budget is the existing interrupt (`Limits::time`, uncatchable). An entry that runs past it ends as a JS error, which is logged. A page interrupted three times has its scripts stopped (section 4).

**Total budget per page load: 5 s of JS.** It is the time spent inside JS, summed over every entry from the first page script to the end of the `load` handlers: compiling and running every page script, `DOMContentLoaded`, `load`, and the timers and callbacks that run in between. It is not wall-clock time, so a slow image that delays `load` does not use it up. Past it, the page's scripts are stopped as for out of memory, and the page stays static. htmx compiles in 88–176 ms on the P4 (quickjs-emulated), so 5 s only stops runaways and pages far larger than the corpus.

**Consequences:**
- **Slow scripts cost frames.** Flings and band prefetch run inside `tick` too, so JS time in a tick delays them; the 30 ms JS budget per tick keeps them moving. The 200 ms entry budgets are a safety net against runaways. They do not deliver the 100 ms p95: small handlers do, and chunks 7 and 8 measure it.
- **Order inside `tick`:**
  1. fling step;
  2. network drain: document, subresources, and host responses, which are queued as JS tasks;
  3. stream drain;
  4. resolve if dirty (style, cut, layout);
  5. start the page scripts if the page is cut and every script is in;
  6. JS tasks: due timers, network and stream callbacks, microtasks, within 30 ms;
  7. resolve again if JS mutated the DOM;
  8. prefetch.

  Only starting the page scripts needs the cut first. Other JS tasks see the last layout either way.
- **No layout inside JS.** JS never runs `resolve()` (it runs the cut), so layout reads (`getBoundingClientRect`, `offsetWidth`, `clientHeight`) return the last layout's boxes, possibly stale, never a forced layout. `getComputedStyle` flushes styles (`resolve_stylist`, once per host call and after each write) but not layout: its used values (`width`, percentage paddings) are the last layout's. None of the four corpus scripts reads layout in the logged paths; htmx's `scrollIntoView` and `getBoundingClientRect` are on modifiers the corpus does not use.
- **Navigation and teardown are queued.** `location.href = …`, form submits and `location.reload()` are queued like `QueueNav` and run after the JS entry returns. Dropping the document or the context never happens inside a call into JS.
- **Stack:**
  - Without rquickjs's `parallel` feature, the stack top is set only when the runtime is created (`runtime/raw.rs: update_stack_top`). So every entry calls `JS_UpdateStackTop` itself, and the 256 KB JS stack limit (M0) counts from the entry point.
  - Native calls made from JS (fragment parsing, selector matching) run on top of that stack.
  - **The DOM thread's stack becomes 768 KB** (`ENGINE_STACK`, both boards, today 512 KB). That is today's 512 KB, which carries the engine without JS, plus the 256 KB JS stack limit. The JS bench thread used 512 KB with the same 256 KB limit, but it had no Blitz frames under it. The deepest entry is dispatch inside Blitz's event driver.
  - The S3 already spawns that thread in PSRAM (`spawn_psram`); the P4 has PSRAM to spare.
  - Chunk 3 measures the high-water mark (`uxTaskGetStackHighWaterMark`) on both QEMUs after the corpus and sets the final size; H1 confirms it on RV32. **Measured:** 456 KB (P4) and 468 KB (S3) in the worst case (a 200-deep tree serialised at the JS limit), 54 KB for the engine without JS, so `ENGINE_STACK` becomes 768 KB as planned (section 12).
- **Idle and wake:**
  - `is_idle()` keeps its meaning (no navigation or subresource in flight) and ignores timers and open streams. Otherwise a `setInterval` page would never be idle, and the README's loop would spin.
  - The new `Browser::next_wake() -> Option<u64>` returns the milliseconds until the next timer, so a board loop can sleep until then. Stream and network events arrive through `tick` as before.
- **Timers use the engine clock** (`now_ms`, `set_clock` in tests), so host tests run a virtual 24 h.

## 2. The script hook

**Decision: a `ScriptHost` trait and a `Dom` facade in the core.** `embedded-browser-js` implements the host. The core gains no dependency on rquickjs, and builds without JS link no C.

```rust
// crates/embedded-browser (engine-neutral, no Blitz types in the API)
pub struct Browser<N: Net, S: BlobStore = NoStore, H: ScriptHost = NoScripts> { .. }
impl<N, S> Browser<N, S> { pub fn with_scripts<H: ScriptHost>(self, host: H) -> Browser<N, S, H>; }

pub trait ScriptHost {
    fn enabled(&self) -> bool { true }                  // NoScripts: false, the code below is skipped
    fn start(&mut self, cx: &mut HostCx, scripts: &[PageScript]);   // after the first cut, scripts in tree order
    fn dispatch(&mut self, cx: &mut HostCx, ev: &DomEvent, path: &[NodeHandle]) -> Outcome;
    fn on_response(&mut self, cx: &mut HostCx, id: ReqId, r: Result<Response, NetError>);
    fn on_stream(&mut self, cx: &mut HostCx, id: ReqId, ev: StreamEvent);
    fn run_tasks(&mut self, cx: &mut HostCx, budget_ms: u32);       // timers, queued tasks, microtasks
    fn next_wake(&self) -> Option<u64>;
    fn unload(&mut self);                                // navigation start: drop the context
}

pub struct HostCx<'a> {
    pub dom: &'a mut dyn Dom,         // the document, through NodeHandle
    pub net: &'a mut dyn HostNet,     // fetch, open, send, close, cancel; through the cache, wire and cookie layers
    pub store: &'a mut dyn BlobStore,
    pub now_ms: u64,
    pub log: &'a mut dyn FnMut(LogLine),   // console and stub-and-log, to the board's logger
}
```

- **The `Dom` facade:** about 45 methods over `NodeHandle` and `&str`, implemented in the core over Blitz's `DocumentMutator` and `query_selector`. They cover:
  - tree reads (parent, children, siblings, tag, node type, text);
  - attributes, `id` and `class`;
  - creating text, elements, comments, fragments and clones;
  - inserting and detaching;
  - `inner_html` get and set, and `parse_fragment`;
  - `query_selector(_all)` in a root, `matches` and `closest`;
  - inline style get and set;
  - form-control value and checked;
  - `is_connected`, `exists`, `release` (free a detached subtree);
  - the last layout's border box, and `focus` and `blur`.

  It is the binding surface, so this is the trait a Rust engine would bind against too.
- **The app's `EventSink` still works.** The core's `Adapter` calls the script host first and then the app's sink. Either one's `default_prevented` cancels the default action.
- **Why not widen today's `Engine` trait:**
  - Widening it means designing an engine-neutral value, function and class API: rquickjs again, minus its macros.
  - The thin glue is the only part that changes with the engine. It maps about 150 members onto engine-free Rust (the `Dom` facade, timer heap, XHR state, SSE parser, URL), which is far less than a second binding layer.
  - `Engine` keeps compile, bytecode and limits. Decided (coordinator, 2026-11-30): the seam sits here.

### Script loading order

1. **The parse is unchanged** (chunked, with its stop). `<script>` text stays in the DOM, and the parser counts it as neither text nor CSS.
2. **First resolve:** the page is styled and cut as today. On a page whose scripts may run under `Config::scripts` (section 0), the cut's budget subtracts `js_heap` when the kept tree has a classic script or an inline `on*` handler (section 4).
   - **The first cut can wait up to 2 s:** since #36, a page that loses content to the cut waits up to `CUT_WAIT_MS` for its subresources before cutting. `fit_page` returns false and nothing is laid out until then. Scripts start only after that first cut, so their start can move by up to 2 s.
   - **Script fetches do not hold that wait:** they hold no layout room (their memory is in `js_heap`), so the wait counts stylesheets and images only. Otherwise a slow script would delay the first frame too.
3. **A cut page runs no scripts if it lost one.** If the parse stop or the cut dropped any classic script, no script runs, so a page is never left half-initialised:
   - **Parse stop:** when the parse stops early, the core scans the rest of the document's bytes for `<script` (ASCII, ignoring case) while they are still in memory. This is conservative: a `<script` inside a comment counts too.
   - **Cut:** `find_cut` reports whether a script lies at or after the cut node in document order.
   - **Then:** the page is cut again without the reservation (a second `find_cut` on the same styled tree, before anything is trimmed), so it shows as much as a page without scripts. It gets no JS runtime.
   - **Scripts kept, reservation applied:** the cut with the reservation keeps every script, and the scripts run.
   - Inline `on*` handlers on such a page are not compiled either.
4. **The kept tree's scripts are collected in tree order.**
   - Collected: classic scripts, meaning no `type` or a JavaScript MIME type.
   - `type="module"` is logged and skipped, so `nomodule` scripts run.
   - Inline scripts take their text.
   - `src` scripts are fetched through the subresource path: they count in `Limits::subresources`, and the new `Limits::script_bytes` (512 KB) caps each one. A `src` may be on any origin, as in browsers: a classic script runs as the page's own code, so it needs no CORS. ESPHome v1 relies on this: by default its device page loads the script from esphome.io (`js_url`), unless the device embeds it (`js_include`). The same-origin rule (section 6) covers the requests scripts make, not where the scripts come from.
5. **Run:** once every script is in, or has failed (a failed script is skipped and logged), they run in tree order.
   - `async` runs like `defer`, since order is the simplest correct choice.
   - `document.readyState` is `interactive` while they run. Then `DOMContentLoaded` fires on the document and bubbles to `window`.
6. **`load`:** fires on `window` (with `readyState = complete`) at the first tick after `DOMContentLoaded` with no subresource in flight.
7. **Same tick:** if the scripts mutated the DOM, the tick resolves again once. For inline scripts, the first frame on screen already shows their effect.

**Not done:**
- Scripts never block parsing, so there is no `document.write`. It is a logged no-op.
- A script element after the cut, or past a parse stop, never runs, and then neither does any other (step 3).
- Scripts that JS inserts later (`createElement('script')`, or htmx processing swapped content) run when they are inserted. That is phase 3 and only if the corpus needs it; the M0 fixtures do not exercise it.

The spike ran the corpus in exactly this order ("in document order, inline and external, as deferred"), with no exceptions.

## 3. Binding model

### Wrappers and identity

- **Wrapper:** a node's wrapper is an rquickjs class object holding its `NodeHandle`.
- **Prototypes:**
  - The prototype is chosen from the node kind and tag when the wrapper is made.
  - The chain is `Node` → `Element` → `HTMLElement` → `HTMLFormElement`, `HTMLInputElement`, `HTMLSelectElement`, `HTMLAnchorElement`, `HTMLTemplateElement`, `HTMLTableElement`, `HTMLButtonElement`, plus `Text`, `Comment`, `Document` and `DocumentFragment`.
  - Tag-specific members (`value`, `form`, `elements`, `rows`, `content`) sit on those prototypes and are generic over the facade.
  - Every name the corpus uses with `instanceof` must exist, or `instanceof` throws. htmx tests `Blob`, `File`, `ShadowRoot`, `FormData`, `Document`, `DocumentFragment`, `Element`, `HTMLElement` and the HTML element names above, so the ones not modelled (`Blob`, `File`, `ShadowRoot`) are empty constructors that no object is an instance of.
- **Identity map:** `NodeHandle → wrapper`, in the host. It is always weak: it holds the object pointer without a reference, and the class finalizer removes the entry. What keeps wrappers alive is the **tree anchor**:
  - **Which anchor:** every wrapper belongs to the anchor of its node's tree. For nodes in the document that is the `document` wrapper, which the global object keeps alive. For a detached tree it is the wrapper of the tree's root, created if needed.
  - **References both ways:** the anchor holds a reference to each member wrapper, and each wrapper holds one to its anchor. Both are reported through the classes' `gc_mark`, so QuickJS's cycle collector sees them as internal edges, not external roots.
  - **Result:** a node in the document keeps its wrapper, expandos and listeners, however often JS drops it and finds it again. A detached tree's wrappers live while anything outside the tree reaches any one of them, and are freed together, cycles included (an element whose listener closes over it).
  - **The common idiom:** take `dashboard.js`'s `render()`. It clones a template card, adds a click listener to a button inside the clone, then appends the card. The button's wrapper is alive through the clone's anchor from the moment it is made, and the listener survives the end of the function.
  - **Moving between anchors happens at mutation time, not later:**
    - *Insert:* inserting a detached tree moves its anchor's members to the target tree's anchor. That is a walk over the anchor's member list, not the Blitz subtree.
    - *Detach:* detaching a subtree walks it once and moves the wrappers found in it to a new anchor, its root's wrapper.
    - *Cost:* small in the corpus (cards, swapped fragments). `innerHTML` replacement detaches the old children the same way.
  - **Bounded:** the document anchor's members are bounded by the nodes in the document, so by the cut.
- **Listeners:** listeners and `on*` handler properties are stored on the wrapper as JS data (a symbol-keyed property). QuickJS traces them.
  - A Rust-side table of persistent functions would root every closure. A closure that captures its element would then keep detached subtrees alive forever, and htmx's swaps every 2 s would leak.
- **Dead handles:** a handle whose node is gone (cut by the ledger, or freed by the core) does not resolve, because handles are generational. Its wrapper then behaves as an empty detached node: reads return `null`, `""` or empty lists, writes are ignored, and the first such use is logged. After a resolve that cut, the sweep removes dead members from the document anchor, so they become collectible instead of living until navigation.

### Lifetime of nodes

- **JS never drops a node; it only detaches.**
  - `removeChild`, `remove`, `replaceChild`, the `innerHTML` and `textContent` setters, `outerHTML` swaps and `replaceChildren` all detach with `remove_node`, never `remove_and_drop_node`.
  - Blitz's own `set_inner_html` drops the old children. The facade instead detaches them, then parses through `HtmlParserProvider`.
  - The core must set `html_parser_provider: Some(Arc::new(blitz_html::HtmlProvider))` in `DocumentConfig`; without it, the dummy provider only clears the node.
  - Detaching keeps every slab slot valid while Blitz's event driver runs its default action after a handler, so a handler that removes its own target cannot make Blitz index a freed node.
- **The sweep** runs after each JS entry batch (end of dispatch, end of `run_tasks`) and after every JS GC.
  1. Every node that JS created (`createElement`, `cloneNode`, `createDocumentFragment`, `DOMParser`, `<template>` contents, parsed fragments) or detached is noted as a detached root.
  2. For each root that is still detached: if no live wrapper sits on any node of its subtree, the facade's `release` frees it (`remove_and_drop_node_with`, whose `on_drop` clears map entries).
  3. After a cut, dead handles leave the document anchor (above).

  The cost is one walk per detached subtree, and those are small in the corpus: fragments and swapped-out items.
- **GC:**
  - QuickJS runs its cycle GC on its allocation threshold.
  - The host also runs `JS_RunGC` and a sweep every 10 s of engine clock while a page has scripts. This catches cycles that the threshold misses on a page that allocates little; the cost is one GC of a heap under 1.5 MB.
  - At navigation the context goes as a whole (section 4).
- **Detached nodes and images:** Blitz starts image and stylesheet loads when a node is added to the document (`process_added_subtree`), not when it is created, so a detached `<img>` loads nothing until it is appended.

### How mutations reach the screen

- **Mutations go through `DocumentMutator`.** Each facade call builds a short-lived mutator, and its drop flushes `<style>` processing and form owners.
  - The mutator marks restyle damage (`ALL_DAMAGE` on inserted nodes and on the parent of a removed node).
  - It sets `IS_IN_DOCUMENT`, maintains the id map, and queues `img` and `link` loads for subtrees added to the document.
- **The facade sets the engine's `dirty` flag** on any mutation. The next resolve does what it does today:
  1. `resolve_stylist`;
  2. `fit_page`, which re-checks the cut (below). Since #36 it skips its walk when `cost::layout_may_change` finds no damage that needs a relayout. So **every script mutation must leave relayout damage that walk sees** (see below);
  3. restyle damage plus the diff of every box's rect, which gives the damage rects;
  4. banded re-raster.

  A class toggle, a text change and a list insertion were measured in M1 at 9 %, 0.5 % and 85 % of the screen. A JS mutation lands on exactly that path.
- **Mutations must be visible to `layout_may_change`.** The walk follows `has_damaged_descendants` from the root and asks whether any node's damage needs more than overflow recalculation.
  - **What Blitz already covers:** its mutator puts `ALL_DAMAGE` on inserted nodes and on the parent of a removed node. Attribute and class changes are restyled by Stylo, which computes their damage.
  - **What chunk 1 checks,** one test per mutation kind (insert, remove, text, attribute, class, inline style, `innerHTML`):
    - that the damage reaches the walk, with the descendant flags set up the ancestor chain;
    - in particular for text changes (`set_node_text`) and for subtrees inserted into a parent that has no box yet.
  - **The fix where it is missing:** the facade marks the node itself with relayout damage. Forcing `full` would also make the cut walk run, but it redraws the whole screen and loses the damage rects.
- **Inline style:** `style.x = v` maps to `set_style_property` and `remove_style_property`. `classList`, `dataset` and `style` are small live views, a wrapper per element made on first use, over the attribute.
- **Selectors:** `querySelector(_all)`, `matches` and `closest` use Blitz's `selectors` code. The corpus needs `#id`, `.class`, tags, attribute selectors with quotes and escapes, compound and descendant selectors, lists and `:not()`, and all are covered (M0). `querySelectorAll` returns a static list.
- **Serialising:** `innerHTML` and `outerHTML` reads use `Node::write_outer_html` (blitz-dom `node/serialize.rs`).

### The cut and script mutations

- **Every resolve re-checks the cut, so scripts are covered.**
  - A script that reveals hidden content (`hidden = false`, a class that turns `display: none` off) or adds nodes is charged by `fit_page` before the next layout.
  - When that passes the budget, the end of the document is cut, exactly as for a late stylesheet (test `content_shown_after_the_cut_is_charged`).
  - Cutting only removes content, so a page cannot oscillate, but content that was cut does not come back.
  - Wrappers of nodes the cut removed become dead handles (above).
- **`fit_page` assumes slab slots follow parse order, and script-created nodes break that.** Three places rely on it:
  - `cut.marks` maps a node's slot to the input bytes parsed before it;
  - the note's `data-shown` figure comes from that mapping;
  - `slab_cost(cut.nodes, doc)` charges the slots the parse filled and the cut emptied, counted from the parse's node total.

  Nodes that scripts create or free take and reuse slots in any order. A later cut would then read wrong marks, and `slab_cost` would miss the slots that scripts filled. **Chunk 1 owns the fix** and its tests. The direction:
  - charge emptied slots from the slab itself (slots allocated minus live nodes), not from `cut.nodes`;
  - keep the byte mapping for the first cut only;
  - once scripts have run, write the note without a byte figure.
- **Bytes that cross the facade are charged:**
  - **Detached nodes:** at the unstyled node weight (380 B, the "makes nothing" unit of the styled bound), plus 2 B per byte of their text and attributes (the parse bound's text weight).
  - **Connected nodes:** text is already charged by the styled bound. Attribute bytes are not (`cost.rs` has no attribute weight, and on parsed pages `document_bytes` bounds them), so the facade keeps a per-page total of the attribute bytes scripts add, charged at 2 B per byte.
  - **Over the budget:** `fit_page` counts these in the ledger, and a facade call that would pass the budget throws a `RangeError` ("page heap exhausted"), which is logged. A single string crossing the facade is at most `script_bytes`.

  Without this, JS could fill Blitz's slab with detached nodes, or a `setAttribute` loop could fill attributes, while its own heap, which sees only wrappers and short strings, stays small.
- **Script sources waiting to run** are capped in total at `js_heap`. They must fit in the JS heap once compiled anyway; past it, later scripts fail and are logged.

## 4. Memory

The 12 MB engine heap is 2.0 MB fixed, plus `page_heap` (9 MB), plus 1 MB of margin for shapes the fit has not seen (docs/m1/truncate.md).

**Amended (owner, 2026-12-01): one budget for the page and its scripts.** The page's ledger plus the live JS bytes stays within `page_heap`. This replaces the fixed 1.5 MB slice once the scripts run. The rest of this section describes the reservation before the change. Where it differs, this block governs:
- **First cut:** unchanged. A page whose scripts may run is cut with `js_heap` held back, because the scripts run after the cut, so no page shows less than before. The hold-back is released just before `start`.
- **From `start` on:** the room the page leaves is shared:
  - **DOM writes** are checked as `charge + bytes + live JS bytes ≤ room`.
  - **The JS limit** is `room − charge`. The core sets it at every JS entry and lowers it after every charge, before JS runs again.
  - **`room`** is `page_heap` less the reserves, the rest of the ledger and `cost::NOTE`.
- **The meter:** the host counts its heap into a `JsMeter` that the core reads, and its allocator refuses a block that would pass the meter's limit. The engine reports that refusal as out of memory.
  - QuickJS's own `JS_SetMemoryLimit` is not used for this: the limit has to move during an entry, and both sides must count in the same unit.
  - A refused DOM write is retried once by the host after a GC (`table.rs`, `retrying`, outside the core's call; test `a_dom_write_refused_for_room_is_retried_after_a_gc`). The retried write that succeeds withdraws its refusal line. The GC there runs at the first refusal of each entry into scripts, then only once the meter has grown half a slack (`js_slack`) since the last one, so a page that catches refusals in a loop does not collect at each (`refused_writes_caught_in_a_loop_do_not_collect_at_each`); the sweep runs every time.
  - **GC pacing** (`js-gc-threshold`). QuickJS collects only when an object allocation passes its GC threshold, which it resets to 1.5 times the live heap after each collection. It never collects because an allocation failed. Under the meter that threshold could lie past the limit, so a heap full of cyclic garbage cost an out-of-memory error.
    - After each block, the metered allocator keeps the threshold at most three quarters of the way from the live heap to the limit, and at least a sixteenth of the limit (and at least 32 KB) below it. So it follows the limit as the core moves it.
    - It also keeps the threshold at least a 64th of the limit (and at least 16 KB) past the live heap, so a mostly live heap is not collected at every object near the limit.
    - A refused block makes the next object allocation collect.
    - Test: `cyclic_garbage_past_a_mostly_live_heap_is_collected_before_the_limit`. It fails without the pacer.
    - Near the limit this collects often; that is the price of not failing.
    - Allocations of strings only never reach QuickJS's GC check. The heap-cap QuickJS row is all strings: 0 collections before and after the change, and the same peaks.
- **Later cuts and resources:** after `start`, `fit_page` and image and stylesheet delivery count the live JS bytes in place of the hold-back.
  - Before the cut check would cut the page because of them, it asks the host to collect garbage, at most once per tick, and checks again.
  - **Consequence:** later cuts now depend on GC timing, which the fixed reservation avoided, and content cut for JS bytes does not come back. The first cut stays deterministic.
- **Checked** (all in PR #50):
  - **Both sides growing in one turn never pass the room** (`the_page_and_its_scripts_never_pass_the_budget_together`, `a_dom_write_is_refused_while_js_holds_the_room_and_taken_after_a_gc`).
  - **QuickJS's count against the allocator:** at a 5 MB heap, the engine's count (`alloc.rs`'s per-block accounting, usable size plus 8 B) equals the allocator's bytes to within 0.01 %, on x86_64 and wasm32 alike (`measure js-heap`). No factor is needed. As everywhere in the gate, malloc's own per-block overhead is not counted. The engine's count does model it as 8 B per block.
  - **The heap-cap `script-fill` rows:** a script fills all the room the page leaves, then `:hover` reveals a large section. Both rows pass under the 12 and 18 MB caps on wasm32:

    | row | JS before the reveal | engine | device total | outcome |
    |---|---|---|---|---|
    | Rust filler, through the meter | 8.25 MB | 9.87 MB | 11.06 MB | the section is cut; the further fills are refused |
    | QuickJS, 64 KB strings until out of memory | 8.23 MB | 9.49 MB | 10.67 MB | the script catches its out-of-memory error; the section is cut |

    Neither aborts.
  - **GC pause** (`measure js-heap`, a full collection):

    | heap | target | all live | half garbage |
    |---|---|---|---|
    | 1.5 MB of objects (2.4 MB heap) | x86_64 | 1.2 ms | 1.8–2.0 ms |
    | 1.5 MB of objects (2.4 MB heap) | wasm32 under Node | 1.9–2.1 ms | 2.7–5.6 ms |
    | 5 MB of objects (5.8 MB heap) | x86_64 | 2.3–3.0 ms | 3.4–5.0 ms |
    | 5 MB of objects (5.8 MB heap) | wasm32 under Node | 4.0–8.2 ms | 8.3–10.6 ms |

    At the 10–20 times the host's time estimated for the P4 (docs/m1/truncate.md), a full GC of a 5 MB heap is about 25–100 ms, so it can pass the 30 ms tick budget alone. QuickJS has no incremental GC. A page whose scripts keep several MB live pays such pauses whenever QuickJS's allocation threshold fires. A ceiling on the JS share would bound them; it is not set (open, below).

- **`Limits::js_heap`, default 1.5 MB on the P4:**
  - **Reserved on script pages:** on a page whose scripts may run under `Config::scripts` (section 0) and whose kept tree has a classic script or an element with an `on*` attribute (the first cut's walk checks both), `fit_page`'s budget is `page_heap − rules − images − reserve − js_heap`. A script page shows up to 7.5 MB of laid-out page. A page without scripts, or one that a board's policy excludes, loses nothing. The cost on real pages is the table in section 0.
  - **Fixed, not live (first cut only since the amendment above):** it is a fixed reservation, as `css_reserve` is. Charging the live JS heap would make the cut depend on GC timing. The reservation is deterministic.
  - **The JS limit:** `JS_SetMemoryLimit(js_heap)`. QuickJS counts every allocation it makes through rquickjs's allocator hook: runtime, context, wrappers, strings and bytecode.
  - **Why 1.5 MB:** htmx peaks at 959 KB with source and 817 KB from stripped bytecode (quickjs-emulated). Native wrappers are smaller than the M0 stub's JS objects, so 1.5 MB leaves about 0.7 MB for growth in a 24 h run. Accepted by the owner (2026-12-01). The S3 boards set their own (smaller) limits.
- **Rust-side host state** sits outside QuickJS's count, so it is bounded by counts:
  - at most 256 timers;
  - at most 8 requests and 4 streams per page;
  - response bodies at most `script_bytes` each, and at most 512 KB in flight in total;
  - a stream's unread queue at most 64 KB;
  - `localStorage` at most 64 KB per origin.

  Over a bound, the call fails as the web API would (`setTimeout` returns 0 and logs, XHR fires `error`, the WebSocket closes with 1009). These bytes come out of the 1 MB margin. The `heap-cap` gate gets script pages (section 9), which is what proves it.
- **Per document:** a runtime and a full context are created when the first script is about to run (152 KB idle). Both are dropped at navigation start, in `start_document`, with the old document and before the new one's bytes arrive.
  - A new runtime per page is the strongest no-leak guarantee across pages. Its cost is one runtime and context creation, a few milliseconds on the P4.
  - `back()` reruns the scripts of the stored page.
- **Out of memory:**
  - **How it shows:** QuickJS cannot always allocate the error object at the cap, so a null or undefined exception is out of memory (`exception_text` already says so).
  - **On any out-of-memory error,** the host runs a GC. If the heap still cannot take `js_slack` more under its limit (section 16; it was 75 % of the limit before), it stops the page's scripts:
    - timers are cleared, requests cancelled and streams closed;
    - wrappers are released, the context and runtime are dropped, and detached nodes are freed;
    - the document stays as it is, a static page that still renders, scrolls and follows links.
  - Otherwise the error is logged as an ordinary JS error.
  - Three interrupts within a minute of engine clock (section 16; over the page's life before), or passing the 5 s load budget, stop its scripts the same way. The board log gets one line. Decided (coordinator): stop and stay static, never reload, because a reload can loop.

## 5. API surface for the corpus, in phases

The union of the four items is 143 logged paths on 35 interfaces, about 100 distinct members (M0 report), plus names used only with `instanceof`. M0 marks the list as a floor: collections returned as plain arrays were not logged member by member. Phases follow the corpus, so each ends with items that run.

| phase | members | corpus that runs after it |
|---|---|---|
| **P1 host and DOM core** | `console`; `setTimeout`, `clearTimeout`, `setInterval`, `clearInterval`, `queueMicrotask` (native); script loading, `DOMContentLoaded`, `load`, `readyState`.<br>`Document`: `body`, `head`, `title`, `documentElement`, `activeElement`, `getElementById`, `querySelector(All)`, `createElement`, `createTextNode`, `createDocumentFragment`.<br>`Node`: `nodeType`, `parentNode`, `parentElement`, `childNodes`, `first/lastChild`, `next/previousSibling`, `appendChild`, `insertBefore`, `removeChild`, `replaceChild`, `cloneNode`, `textContent`, `isConnected`, `getRootNode`, `isSameNode`, `contains`.<br>`Element`: `id`, `className`, `tagName`, `classList` (`add`, `remove`, `toggle`, `contains`, `length`), `attributes`, `get/set/has/removeAttribute`, `children`, `firstElementChild`, `matches`, `closest`, `querySelector(All)`, `innerHTML`, `outerHTML`, `insertAdjacentHTML`, `remove`, `before`/`after`/`append`/`prepend`.<br>`HTMLElement`: `style` (property set and get, `cssText`), `dataset`, `hidden`, `innerText` (set as `textContent`).<br>Form controls: `name`, `value`, `checked`, `form`, `HTMLFormElement.elements`.<br>`HTMLTableElement.rows`, `HTMLTemplateElement.content`, `DOMParser.parseFromString` (text/html). | Tasmota's and ESPHome's DOM parts, the dashboard without network |
| **P1 events** | `EventTarget` (`add/removeEventListener` with capture, once and passive accepted, `dispatchEvent`) on nodes, `document` and `window`; `Event` (`type`, `target`, `currentTarget`, `bubbles`, `cancelable`, `defaultPrevented`, `preventDefault`, `stopPropagation`, `stopImmediatePropagation`, `detail`), `CustomEvent`, `MouseEvent` fields (`clientX/Y`, `button`), `KeyboardEvent.key`, `MessageEvent.data`, `ProgressEvent` (`loaded`, `total`, `lengthComputable`).<br>Handler properties and inline `on*` attributes, compiled on first dispatch as `function(event) { with (document) with (this.form || {}) with (this) { … } }` (Tasmota's slider uses `value` as a bare name). | the same, interactive |
| **P2 network** | `XMLHttpRequest` (async only: `open`, `send`, `abort`, `setRequestHeader`, `getResponseHeader`, `getAllResponseHeaders`, `overrideMimeType`, `readyState`, `status`, `statusText`, `response`, `responseText`, `responseURL`, `timeout`, `withCredentials`, `upload` as an inert target, `on*` and `readystatechange`, `load`, `error`, `abort`, `timeout`, `loadend`); `fetch` with `Request` and `Response` (`ok`, `status`, `headers`, `text`, `json`), `Headers`, `AbortController` (signal on fetch); `FormData` (`append`, `delete`, `get`, `has`, `set`, `forEach`, `keys`, `entries`, built from a form), `URL` and `URLSearchParams` (on the `url` crate the core already links); `EventSource` (`onmessage`, named events, `readyState`, `close`, reconnect with `retry` and `Last-Event-ID`); `WebSocket` (`send` text and binary, `close`, `readyState`, `onopen`, `onmessage`, `onclose`, `onerror`, `binaryType = "arraybuffer"`). | all four items |
| **P3 the rest** | `localStorage` and `sessionStorage` (`getItem`, `setItem`, `removeItem`, `clear`, `key`, `length`); `location` (`href`, `origin`, `protocol`, `host`, `hostname`, `port`, `pathname`, `search`, `hash`; setting `href` and `assign`/`replace`/`reload` navigate, queued); `history` (`pushState`/`replaceState` update `location` without loading, `back` → `Browser::back`, `popstate`); `CSS.escape`; `XPathEvaluator` and `document.evaluate` (empty results: htmx looks up `hx-on:` attributes and accepts none); `getBoundingClientRect` (last layout), `scrollIntoView` (scrolls to the last layout's box), `focus`, `blur`; `innerWidth`/`innerHeight`, `devicePixelRatio`, `navigator.userAgent`/`onLine`, `performance.now` (QuickJS has it, on the engine clock); `requestAnimationFrame` (a 16 ms timer); scripts inserted by JS (only if the corpus needs it). | the corpus with every logged path, plus the soak |
| **stub-and-log (all phases)** | A table of known-but-unmodelled names: `Blob`, `File`, `ShadowRoot`, `Element.animate`, `getContext`, the form validation API (`willValidate` and others: false or empty), `selectionStart`/`End`. Each returns a callable, constructible stub whose members are further stubs (the M0 stub DOM's model), and its first use per page is logged. Unknown globals stay `undefined`, so `typeof` checks and UMD wrappers take the right branch; unknown members of DOM objects are `undefined`, as in a browser (pages probe expandos). | — |

**Events from the core:**
- **Existing kinds** (`EventKind`): pointer down, up and cancel, click, keydown, input, focus and blur.
- **`submit`** (cancelable): dispatched to the form owner when a click on a submit button or an Enter in a single-field form gets past JS's own handlers. If JS prevents it, the click's or key's default action is prevented too, which is the only way to stop Blitz's `submit_form`. This needs no fork, and htmx's `hx-post` forms rely on it.
- **`change`:**
  - for checkboxes and radios, after the default action toggles them;
  - for text inputs, on blur if the value changed since focus;
  - for selects and range inputs, when their value changes.
- **Confirmed gap: Blitz cannot operate `<select>` or `<input type=range>`.** In our fork at the pin (`6ab4e72b`), blitz-dom knows `select` only as focusable, as a form-owner element and as an accessibility role; `range` appears only as the slider accessibility role.
  - There is no option list, no option choice and no slider drag in its pointer or keyboard code.
  - So ESPHome's mode select and Tasmota's slider can be changed only by scripts. Touch cannot change them, and their `change` handlers never fire from a tap.
  - Roadmap `eng-select-and-range-inputs` tracks the engine work: a fork patch or a core-drawn picker. J2's own `change` synthesis is ready for them when they exist.

Not in J2:
- **`Intl`** (absent in QuickJS-ng);
- **`TextEncoder`/`TextDecoder` and `structuredClone`** (not in the corpus; cheap to add later);
- **`Worker`, `IndexedDB`, `navigator.serviceWorker`** (left `undefined`);
- **Cross-origin requests:** refused (section 6), so there is no CORS machinery.

## 6. Network, timers and streams on `Net`

- **Same origin only.** A script's fetch, XHR, WebSocket and EventSource must target the page's own origin: the same host and port, with the scheme `http` or `ws` on an `http` page and `https` or `wss` on an `https` page. Anything else fails the way a network error does, and the first one per page is logged:
  - fetch rejects with a `TypeError`;
  - XHR fires `error`;
  - a WebSocket fires `error`, then `close` with 1006;
  - an EventSource fires `error` and does not reconnect.

  Redirects: since #35 the core follows them itself (`wire.rs`; adapters return the 3xx), so every hop is checked, and a hop to another origin fails the request.
  - **No stale copies for scripts:** a script request that fails is not answered with a stored copy. #35's `CacheNet` returns one marked `Response::stale` for page loads; for a script, the host turns such a response back into the network error. A dashboard polling its device must see that the device is down, not old values.
  - **The origin is the page's,** not the script's. ESPHome's `www.js` from esphome.io may talk to the device that served the page.
  - **No override in J2.** A per-origin list of extra targets could be added to `Config` if a page needs one; none of the corpus does.
  - **Evidence from the M0 logs** (docs/m0/js-spike/report-i686.md, the fixtures' page URLs):
    - the dashboard (page `http://panel.local:8123/`) uses `location.origin` for `GET /api/states`, the service POSTs and `ws://panel.local:8123/api/websocket`;
    - htmx (`http://garage.local/`) uses `/status`, `/door/toggle`, `/details`, `/setpoint`;
    - Tasmota (`http://192.168.1.50/`) uses `.?m=1…`;
    - ESPHome v1 (`http://livingroom.local/`) uses `/events` and the `/switch/…`, `/light/…`, `/cover/…`, `/select/…` POSTs.
  - **No cross-origin call in any of the four.** The one caveat is the dashboard: it is synthetic and assumes it is served by Home Assistant itself (for example from HA's `www` folder). A dashboard on another host would need HA's origin on the list *and* cross-origin access, which J2 does not give.
  - Cookies go with these same-origin requests (`withCredentials` and `credentials` are accepted and have no effect).
- **Requests:** fetch and XHR call `HostNet::fetch`, which is `Net::fetch` behind the core's existing layers: HTTP cache, then cookies and `Accept-Encoding` (wire), then decoding.
  - Requests from JS skip the cache's back-navigation `allow_stale`, and their responses are cached by the usual rules.
  - `Request::max_bytes` = `script_bytes`.
  - JS cannot set `Cookie`, `Host`, `Accept-Encoding`, `Content-Length`, `Connection` or `Origin` (the Fetch API's forbidden list); the core sets them.
  - `Method` gains `Put`, `Delete`, `Patch`, `Head` and `Options` (htmx's `hx-put` and `hx-delete`; the corpus uses GET and POST only). `Method` is not `#[non_exhaustive]` today (`net.rs`), so chunk 2 adds the attribute together with the variants. That is a breaking change, made once, while nothing is published.
  - XHR `timeout` is a host timer that calls `Net::cancel` and fires `timeout`. Responses go to the host through `on_response` (the core routes them by `ReqId`, beside the document's and subresources' `Pending`).
- **Streams:** `Net` gets four defaulted methods, so existing adapters compile unchanged and report streams as unsupported.

```rust
pub enum StreamKind { EventSource, WebSocket { protocols: Vec<String> } }
pub enum Message { Text(String), Binary(Vec<u8>) }
pub enum StreamEvent {
    Open { status: u16, headers: Vec<(String, String)>, protocol: Option<String> },
    Data(Vec<u8>),          // EventSource: body bytes as they arrive
    Message(Message),       // WebSocket: one whole message
    Closed(Result<Option<(u16, String)>, NetError>),
}
trait Net {
    // existing fetch, poll, cancel …
    fn open(&mut self, request: Request, kind: StreamKind) -> Option<ReqId> { None } // None: unsupported
    fn send(&mut self, _id: ReqId, _msg: Message) {}
    fn close(&mut self, _id: ReqId, _code: u16) {}
    fn poll_stream(&mut self) -> Option<(ReqId, StreamEvent)> { None }
}
```

- **One primitive for both kinds:**
  - **WebSocket:** framing, ping and pong and the close handshake stay in the adapter. In the simulator it is `tungstenite`. The device client is chosen in chunk 7, which measures both candidates' flash on the S3:
    - `tungstenite` over ESP-IDF's TCP and TLS (Rust);
    - ESP-IDF's `esp_websocket_client` (C, over the `esp_transport` that `esp_http_client` already links).

    The owner prefers Rust where possible, so `tungstenite` is the default unless the S3's room rules it out.
  - **EventSource:** the adapter streams the body of a GET. The host's engine-free Rust parses the text event stream (`event`, `data`, `id`, `retry`) and reconnects with `Last-Event-ID` after the `retry` delay (default 3 s).
- **The wire layer applies to both:** cookies on the handshake and the request, and `Set-Cookie` from the handshake response. The HTTP cache never sees streams.
- **`tick` drains streams** with `poll_stream` after `poll`, within the tick's JS budget. A stream's events wait in its queue, which is bounded at 64 KB; past that, a WebSocket closes with 1009 and an EventSource reconnects.
- **Timers:** a min-heap on the engine clock in the host. Nested timers are clamped to 4 ms, as in browsers, and `setInterval` to at least 10 ms. A tick runs the due timers in order within its budget.
- **`localStorage`:** a `BlobStore` blob per origin, key `ls.<16 hex of the origin's hash>`.
  - It is loaded on first use and written at most once per tick when changed, as `cookies.jar` is. `NoStore` keeps it in RAM.
  - `sessionStorage` is in RAM for the `Browser`'s life.
- **Keys:** the `ls.` and `jsbc.` prefixes cannot collide with the HTTP cache's keys (16 hex digits, then `.h` or `.b`) or with `cookies.jar`.

**As built (chunk 2, `js-j2-net-streams`).** Where the code settled a detail the text above leaves open:
- **API:** `Method::{Put, Delete, Patch, Head, Options}` with `as_str` and `has_body`; `StreamKind`, `Message`, `StreamEvent` and the four `Net` methods as above, re-exported from the crate root.
- **`Request::same_origin`:** a new field (`Request` is `non_exhaustive`). The wire layer fails a redirect hop to another origin when it is set, which is how "every hop is checked" is enforced for script requests (a navigation may still be redirected anywhere). The host sets it on `fetch` and XHR. Streams always have it.
- **Streams in the wire layer:** `Cookie` on the handshake (`ws:` counts as `http:`, `wss:` as `https:`), no `Accept-Encoding`, every `set-cookie` of `Open` into the jar. An EventSource answered with a redirect is followed there, under the caller's id, within the origin; a WebSocket handshake is not redirected. `CacheNet` forwards the four methods untouched, so the cache never sees a stream.
- **`close`:** an EventSource is dropped and delivers nothing more; a WebSocket runs its close handshake and still delivers its final `Closed`, which is when `close` fires. So `Closed` ends every stream except an EventSource the host closed.
- **Routing:** `route.rs` holds `Routes` and `RouteNet`, the outermost layer (around the cache). The host starts a request with `RouteNet::fetch_host`; its completion leaves `poll` (the engine never sees it) and waits in `Routes::next`. Streams and cancel pass through. It is not wired into `Browser` yet: that is two lines (a `Routes` field, `RouteNet` in `net!`) for the script hook, and `Routes::next` is what `tick` drains into `on_response`. Until then the module is test-only.
- **`FixtureNet`** (`fixture.rs`, public, so later chunks' tests in other crates can use it): canned responses per URL and method, `fail`, `hang`, scripted streams, `echo` for WebSockets, and public logs of requests, sent messages, closes and cancels.
- **`SimNet` streams:** one thread each. WebSocket: tungstenite 0.28 with rustls (webpki roots), messages up to 1 MiB, a 2 s close-handshake limit; the thread polls the host's commands every 20 ms. EventSource: the GET's body in chunks of up to 4 KiB; `close` is noticed at the next read, so a silent connection holds its thread until the server writes or hangs up.
- **`EspNet`** maps the new methods to `esp_http_client`. Its streams are chunk 7, below.

**As built (chunk 7, `EspNet` streams; board wiring and the S3 gate are still open).**
- **Threads:** a stream runs on its own PSRAM thread (`EspNetConfig::max_streams`, default 2; `open` is `None` past it), never on a fetch worker. Queues (`streams.rs`) are bounded at 64 KB each way: a full event queue stops the reading (TCP back-pressure), an over-full send queue ends the stream with an error, a WebSocket message over 64 KB closes with 1009. A host `close` of an EventSource removes it at once; a WebSocket gets a close command and still delivers `Closed` (2 s limit).
- **EventSource:** `esp_http_client` GET, body read in 2 KB chunks with a 500 ms read timeout (`ESP_ERR_HTTP_EAGAIN` is "idle"), so a close is noticed within 0.5 s. `Open` carries every header, names in lower case.
- **WebSocket:** `esp_transport` (TCP or TLS against the certificate bundle, already linked by `esp_http_client`), our own handshake (`session.rs`: `Cookie` and the core's headers, `Sec-WebSocket-Accept` checked, every response header and the chosen subprotocol in `Open`, refusal is `handshake refused: HTTP n`) and `tungstenite` 0.28 **without its `handshake` feature** for framing, ping and pong and close. S3 js image: tungstenite with `handshake` +123.6 KB, this about +62 KB (including the few KB of the QEMU selftest), `esp_websocket_client` (C) +20.9 KB, each measured with the code reachable (probe branches). The C client was not chosen: the owner prefers Rust, and the Rust build keeps the 64 KB margin (95.5 KB free).
- **Fetch workers** now have an overall deadline (`EspNetConfig::deadline`) and a cancel flag, allocate fallibly and refuse CR/LF in header names and values; EspNet refuses private addresses for `Request::block_private` through the core's `resolve_public`.
- **Host tests:** `streams.rs`, `limits.rs`, `session.rs` against tungstenite as the peer (`crates/embedded-browser-esp/host-test`, cargo).

## 7. Bytecode cache (later, only if compile time matters)

**Built (2026-12-03), with the lazy bodies: [section 21](#21-compiled-scripts-in-the-store-as-built-js-store-2026-12-03).** It differs from the design below in that the stored bytecode is the lazy blob, keyed by name and source, checked per KiB on every read rather than once, and kept for every script of 2 KiB or more.

**Not part of the main J2 path.** The cache is its own chunk (`js-j2-bytecode-cache`), started only if hardware numbers (J1 or chunk 8) show that compiling page scripts misses a target. The quickjs-emulated estimate is 88–176 ms for htmx and 3–8 ms for the other three items, inside every target. Until then:
- scripts are compiled at every load;
- `Engine::from_bytecode` is already `unsafe` on main (#36), so nothing can feed it bytes from the store by accident.

The design below is fixed now, so the chunk starts from it.

- **Threat model:**
  - The store is an SD card (ADR 0010), which anyone with the device in hand can rewrite.
  - `JS_ReadObject` does not validate its input, so forged bytecode is native code execution, and corruption is a crash.
  - A plain checksum stops corruption, not forgery. **Decision: a keyed MAC under a per-device secret.**
- **Key:** `jsbc.<32 hex>`, a SipHash-2-4 128-bit hash of the script's source under secret key k1.
  - Keying by source rather than URL caches inline scripts too, and can never serve bytecode for a source that changed.
  - Without k1 a page cannot steer two sources onto one key.
  - The source still arrives first, through the HTTP cache's freshness rules, so the cache saves compiling, not fetching. Hashing 52 KB costs about 1 ms.
- **Value:** magic `EBJS`, format version, build id, source length, bytecode, then a SipHash-128 MAC under k2 over everything before it.
  - The build id is a compile-time constant from `build.rs`: rquickjs and QuickJS-ng versions, target triple, the C flags (`-D__STDC_NO_ATOMICS__`) and the crate's version and git hash, so bytecode never crosses builds.
- **Secrets:** k1 and k2 (2 × 16 bytes) come from `Config::store_secret`.
  - The board makes them once with the hardware RNG and keeps them in NVS flash.
  - Without a secret the bytecode cache is off and scripts are compiled every time.
  - Host tests pass a fixed secret.
- **No new dependency:** `siphasher` is already in all three lock files; it becomes a direct dependency of `embedded-browser-js` at the locked version.
- **`Engine::from_bytecode` is `unsafe`** (main, #36), and its contract is "bytes from `to_bytecode` of this build".
  - The only caller is `bytecode::load(&Verified)`.
  - `Verified` can only be built by the function that checked the MAC, the build id and the length.
- **Policy:**
  - Stripped bytecode also saves heap (141 KB for htmx), which is a second reason to build the chunk if `js_heap` turns out tight.
  - Scripts under 2 KB are not cached, because they compile faster than a store read.
  - Bytecode is stripped (no source kept), so htmx saves 141 KB of heap. `Function.prototype.toString` then returns a stub body, which none of the corpus uses (M0).
  - An entry that fails the check is removed and the script is compiled. It is written back after a successful compile, at most one per tick.

## 8. Flash on the S3

**Measured in chunk 3, then refitted for the leaner bindings: the numbers, the refitted tables and the verdict are in [section 12](#12-chunk-3-as-built-js-j2-quickjs-host-2026-12-01).** What follows is the estimate made before the measurement.

The estimate is per member, from code shape, at `opt-level = "s"`, fat LTO and Xtensa:
- **Bound members:** about 0.3–0.6 KB each for the rquickjs trampoline, the argument conversion and the facade call;
- **Facade members:** about 0.3–0.8 KB each over Blitz calls that are already linked: selectors, html5ever fragment parsing, the serializer, the `url` crate.

**The "already linked" basis is not checked.** The engine never sets `html_parser_provider`, and nothing calls the serializer, so fragment parsing and `write_outer_html` are probably dead-stripped from today's image. Chunk 3's size probe replaces these guesses with a number before chunks 4 and 5 are written:
- It binds members that pull in real code: `innerHTML` get and set, `querySelector`, `addEventListener` with a dispatched click, and a few trivial getters.
- It measures the image delta with `espflash save-image` and refits the table.

| phase | estimate | basis |
|---|---|---|
| P1 host: trait, facade read side, script loading, timers, console, sweep | 25–45 KB | about 40 facade and host functions |
| P1 DOM core and events, about 100 bound members | 70–130 KB | 100 × 0.3–0.6 KB glue, plus facade writes, events, inline handler compile |
| P2 network: XHR, fetch, Headers, FormData, URL, URLSearchParams, EventSource, WebSocket | 35–60 KB | about 60 members, SSE parser, stream plumbing in the core |
| P2 device WebSocket client (chunk 7 picks) | 10–60 KB | `esp_websocket_client` 10–20 KB (its `esp_transport` is already linked); `tungstenite` with `sha1`, `base64` and `httparse` about 40–60 KB |
| P3 storage, location, history, CSS.escape, XPath stub, stub table | 15–35 KB | about 40 members, mostly trivial |
| bytecode cache (later chunk, if built) | 3–6 KB | SipHash (`siphasher`, already locked), the header check |
| **total** | **155–330 KB** | against **362 KB left** on `s3-qemu-browser` with the engine |

- **It fits, with little to spare.** If chunk 3's measurement points past the room, the trims, in order of size, are:
  - drop QuickJS's `JS_ComputeMemoryUsage` and its `fprintf` family (about 26 KB, quickjs-emulated);
  - cut BigInt and regexp intrinsics (a fork that stubs intrinsics);
  - trim fonts and Stylo tables.

  `budget.toml` is not raised without the owner (ADR 0004).
- **The measurement suite no longer fits once J2 lands.** `js-bench` (+237 KB) has only 124 KB left on the S3 today. So the S3 CI gate moves to the production `js` image (engine plus J2), and `js-bench` keeps running on the P4 QEMU only, or as a reduced suite on the S3. Decided (coordinator); the budget stays at 8 MiB.
- **The P4 has room:** 1.23 MiB is left with the engine.

## 9. Test plan

- **Host, core** (`crates/embedded-browser`, no C):
  - a Rust mock `ScriptHost` checks the hook:
    - script order, and `defer`, `async` and `module` handling;
    - `DOMContentLoaded` and `load` timing;
    - the policy: `All` by default (`file:` included), `Origins` and `Off` restrict it, and an excluded page makes no host calls;
    - a page whose cut or parse stop drops a script runs none, and is cut without the reservation;
    - the `js_heap` reservation shrinking the cut deterministically;
    - the slab-slot fix: a cut after script-created and script-freed nodes charges the right slots;
    - cross-origin requests refused;
  - the facade: detach-not-drop, `release`, the detached-node charge and its `RangeError`, `innerHTML` with `HtmlProvider`, `submit` and `change` synthesis;
  - `next_wake` and `is_idle`;
  - stream defaults on an old `Net`.
- **Host, JS** (`crates/embedded-browser-js`, the real `Browser` with a fixture `Net`):
  - **Corpus:** a fixture replayer serves each item's `fixtures.json` (HTTP, WebSocket and SSE) on the virtual clock, and the M0 harness's phases are reused through the real API: load, 10 s of timers and network, a tap on every element with a click handler, then `input` and `change` on selects and inputs.
  - **Oracle:** the M0 network log per item (the same requests and messages in the same order, with Tasmota's `[object Object]` stub artifact fixed), zero JS exceptions, and end-of-run DOM assertions: texts and classes the fixtures imply.
  - Tasmota and ESPHome are skipped when not fetched (licences), as today.
- **Heap-cap cases** (the gate, extended to script pages):
  - the four corpus items at the end of their run;
  - an htmx page navigating to Einstein, the binding navigation case;
  - an allocation runaway inside a timer: scripts stop, the page stays, and the heap returns to its pre-script level plus the page;
  - a detached-node flood ending in a `RangeError`;
  - a script that reveals a large hidden section, which is cut.

  The gate's wasm32-wasip1 build needs QuickJS's C for wasm32, so the JS cases need wasi-sdk in the image, or i686 Linux in Docker (M0's 32-bit run) with the same counting allocator. Chunk 6 picks whichever the CI image can carry.
- **Soak on the host:** a virtual 24 h on each item, with the fixture replayer repeating its periodic messages. Rejected-request paths are included (timeouts, closed sockets, OOM in a callback).
  - Assert, after warm-up: Blitz node count, identity-map size, listener count, timer count, streams, the JS heap after `JS_RunGC`, and the host's in-flight bytes. Each is flat, or bounded by the cut.
  - **ESPHome's log:** whether its handler appends to `<pre id="log">` without bound is to be confirmed on the fetched script in chunk 6. If it does, its steady state is the cut (newest lines fall off the end), and the soak asserts that each log event's time stays bounded once at the cut. This needs checking, since `innerHTML +=` re-serialises the whole log. As built (section 16): it does; the writes past the budget are refused, the log stays as it is, and the page keeps running.
- **QEMU:**
  - **P4** (`-icount`): the corpus through the real `Browser` with JS, for instruction counts of page load and touch→pixel per tap, converted as in quickjs-emulated, and the DOM thread's stack high-water mark.
  - **S3:** the dashboard golden after its scripts ran against the fixture net, the size gate on the `js` image and the realign scan.
- **Hardware (H1):** touch→pixel p95 ≤ 100 ms, measured from the touch interrupt to the panel flush of the damage over the corpus taps, and the 24 h soak on the P4 with a real Tasmota or ESPHome device and the dashboard against a test server. The S3 follows when its boards exist.

## 10. Implementation chunks

| # | node | chunk | lane | depends on | parallel with |
|---|---|---|---|---|---|
| 0 | `js-decide-j2-design` | owner decisions, done 2026-12-01 (below) | owner | — | — |
| 1 | `js-j2-script-hook` | core: `Config::scripts` policy (`All` by default, `Origins`, `Off`), `ScriptHost`, `NoScripts`, `HostCx`, the `Dom` facade over `DocumentMutator`, `HtmlProvider` in `DocumentConfig`, script collection and order, the no-script-if-one-was-dropped rule, script fetches kept out of the first cut's subresource wait, relayout damage for every facade mutation (so `layout_may_change` sees it), `js_heap` and `script_bytes` limits, the detached-node charge, **the slab-slot fix in `fit_page`** (marks, `data-shown`, `slab_cost`), same-origin checks, `next_wake`, `submit` and `change` synthesis; mock-host tests | host | 0 | 2 |
| 2 | `js-j2-net-streams` | core and sim: `#[non_exhaustive]` on `Method` plus its new variants, the stream API with defaults, wire layer for streams, routing host requests by `ReqId`; `SimNet` streams (tungstenite); a fixture `Net` for tests | host | 0 | 1 |
| 3 | `js-j2-quickjs-host` | `embedded-browser-js`: `QuickJsHost` (runtime per document, entry guard with the `HostCx` pointer, `JS_UpdateStackTop` and budgets), timers, console, microtasks, OOM, interrupt and 5 s load-budget policy; **S3 size probe** (`innerHTML` get and set, `querySelector`, one event and a few getters; image delta, refit section 8); stack high-water mark on both QEMUs, `ENGINE_STACK` set | host, with one docker run | 1 | — |
| 4 | `js-j2-dom-bindings` | wrappers, prototypes, weak identity map with tree anchors, sweep and GC; P1 DOM core and events (dispatch through the adapter, inline handlers with scope); stub-and-log table | host | 3 | 5 |
| 5 | `js-j2-network-apis` | P2: XHR, fetch, Headers, AbortController, FormData, URL, URLSearchParams, EventSource (parser, reconnect), WebSocket | host | 2, 3 | 4 (separate modules; one shared registration list) |
| 6 | `js-j2-corpus-soak` | P3 members, `localStorage` on `BlobStore`; the corpus tests with the fixture oracle, the virtual 24 h soak, the heap-cap script cases | host | 4, 5 | — |
| 7 | `js-j2-on-device` | `EspNet` streams: the WebSocket client choice (`tungstenite` unless the S3's flash rules it out, measured against `esp_websocket_client`) and a streaming GET for SSE; board wiring (`js` feature builds `QuickJsHost`, the board's `Config::scripts` policy); the S3 gate on the `js` image; the corpus in both QEMUs | docker | 6 | — |
| 8 | `js-j2-hardware-targets` | touch→pixel p95 and the 24 h soak on the P4 | hardware | 7, `js-j1-quickjs-on-p4` | — |
| 9 | `js-j2-bytecode-cache` | only if J1 or chunk 8 shows that compiling misses a target: the section 7 cache (keyed source hash, build id, SipHash MAC, NVS secret, `Verified`) | host | 6, `js-j1-quickjs-on-p4` | 7, 8 |

- **The host chunks do not wait for hardware.** Only chunk 8 needs H1, through J1's node.
- **Chunks 1 and 2** touch different files (`engine.rs` and `lib.rs` against `net.rs`, `wire.rs` and the simulator), so two workers can run at once.
- **Chunks 4 and 5** share only the global registration list.
- **Engine gap outside J2:** `eng-select-and-range-inputs` (Blitz cannot operate selects and sliders) is not a prerequisite of any chunk. Only the J2 umbrella's "the corpus pages work" waits on it.
- **Chunk 3's size probe** is the one design-shaping result left: if it points past the S3's room, the phases are reordered or trimmed before chunks 4 and 5 start.

## 11. Chunk 1 as built (`js-j2-script-hook`, 2026-12-01)

The core side of sections 0–4, built with a mock host (`src/script_tests.rs`). There is no QuickJS yet (chunk 3). New modules: `script.rs` (the public API), `dom.rs` (the facade, the host's network, the script scans), hooks in `engine.rs`.

**API:**
- `Config::scripts: ScriptPolicy` (`All` by default, `Origins(Vec<String>)`, `Off`) and `ScriptPolicy::allows(url)`.
- `Limits::js_heap` (1.5 MB) and `Limits::script_bytes` (512 KB).
- `Browser<N, S = NoStore, H: ScriptHost = NoScripts>`:
  - `with_scripts(host)`;
  - `next_wake() -> Option<u64>` (ms from now);
  - `set_logger(FnMut(LogLine))` (default: stderr);
  - `host()` and `host_mut()`.
- `ScriptHost`: `enabled`, `start`, `dispatch`, `on_response`, `run_tasks`, `next_wake`, `unload`. `NoScripts` says not enabled.
- `HostCx { dom, net, now_ms, log }`.
- `HostNet`: `fetch(Request) -> Result<ReqId, NetError>`, `cancel`, `store()`.
- `Dom`: 50 methods over `NodeHandle` and `&str`, grouped as in section 2. Also `DomError` (`HeapExhausted`, `Syntax`, `Hierarchy`, `NotFound`), `NodeKind`, `DomRect`, `PageScript`, `LogLine` and `LogLevel`.
- `EventKind::{Submit, Change, Load}` and `DomEvent::key`.

**As designed:**
- Collection and order:
  - classic scripts run in tree order;
  - `type=module` is logged and skipped, `nomodule` runs, data blocks (`application/json`) are ignored;
  - `src` scripts are fetched after the first cut (subresource count, `script_bytes` each), and sources are capped at `js_heap` in total.
- The rule that no script runs once one was dropped: the parse-stop scan for `<script`, a `find_cut` with the reservation, then a scan of the cut. When the cut dropped a script, the page is cut again without the reservation.
- `load` waits for subresources. Detach, not drop; `release` is deferred to the end of an event dispatch.
- The detached-node charge (460 B, plus 64 B a slot of its attribute vector and 2 B per byte of text and attributes) is in the ledger and the cut's budget, and a facade call over the room fails with `HeapExhausted`.
- Same-origin checks, with `file:` to `file:`. No stale copy for script requests. The forbidden headers are stripped.
- `submit` (click on a submit button, and Enter) and `change` (checkbox and radio after the toggle; text field on blur) are synthesised.
- **Damage:** every mutation kind (insert, remove, text, `textContent`, attribute, class, `hidden`, inline style, `innerHTML`, insert under a `display: none` parent) leaves damage that `layout_may_change` walks. Each is tested at the cut check's vantage after a render. No facade fix was needed at the pin.
- **Slab:** emptied slots are `cut.nodes + slab_extra − live nodes`. `slab_extra` counts the slots that the facade's nodes took above the parse's highest slot, so a reused slot counts once. The byte mapping serves until scripts have run. A later cut then writes the note without `data-shown`. Without scripts, `slab_extra` is 0 and the formula is today's.

**Calls made here (deviations from the text above):**
1. **`HtmlProvider` is not set in `DocumentConfig`.**
   - The facade calls blitz-html's fragment parser (`DocumentHtmlParser::parse_inner_html_into_mutator`) directly.
   - The document's provider also parses `<iframe>` content (blitz-dom `iframe.rs`), which renders empty today. Setting it would change pages without scripts, and their memory would be outside the ledger.
2. **`HostNet::fetch` returns `Result<ReqId, NetError>`.**
   - A refused request (cross-origin, unparsable URL) fails at once, and the host reports it as the web API would.
   - The alternative was a synthetic id in the `Net`'s id space, which could collide.
3. **The store is `cx.net.store()`, not a `HostCx` field.** The HTTP cache layer holds `&mut` to the store whenever the network is reachable, so the two cannot be lent at once.
4. **`on_stream` is not in the trait yet.** Chunk 2 owns `StreamEvent` and adds it with a default. Routing by `ReqId` is built for `fetch`: host ids are kept in the script state, not in `Pending`. Wiring chunk 2's `Routes`/`RouteNet` and `poll_stream` into `Browser` (and closing streams on navigation) is left to chunk 5 (`js-j2-network-apis`), which should then replace this routing; until then `HostNet` checks the origin itself as well as setting `Request::same_origin`.
5. **Redirects:** `HostNet::fetch` sets `Request::same_origin` (chunk 2), so the wire layer fails a hop to another origin, and the core also fails a response whose final `url` is on another origin. The second check covers a copy the HTTP cache stored for an earlier navigation that was redirected across origins: the cache sits above the wire check, and a stored copy carries its final URL.
6. **`ScriptHost::next_wake` returns engine-clock time.** It takes no `HostCx`. `Browser::next_wake` turns it into milliseconds from now.
7. **`DOMContentLoaded` is fired by the host at the end of `start`.** The core dispatches `load` as `EventKind::Load` at the document.
8. **Synthesised events go to the host only.** `submit`, `change` and `load` do not reach the app's `EventSink`, so pages without scripts and their sinks see the events they saw before.
9. **A prevented Enter keydown no longer submits.** This holds for every page, sink or host. The core's implicit submission used to run anyway, against `EventSink`'s documented contract.
10. **Attribute charge is the live delta.** `setAttribute` charges new minus old bytes, and removal gives them back. A monotonic total would let a dashboard that rewrites an attribute every second exhaust the budget within a day.
11. **Nodes inserted since the last cut check stay charged at the detached weight** (`fresh`) until the next check counts them as laid out. A create-and-append loop is bounded within one JS turn.
12. **The room for the charge is what the ledger leaves.** That is `page_heap` less the reserves and the rest of the ledger, as the text says. Consequence: **on a page the cut filled, scripts can create almost nothing** The corpus pages are not cut. *Settled by the one-budget amendment (section 4): the hold-back is the scripts' once they start (`the_hold_back_goes_once_scripts_start`).*
13. **`set_value` writes the `value` attribute.** It is Blitz's only path to a text field's editor, so the default value changes too.
14. **`is_idle` ignores the host's requests,** as it ignores timers and streams; `src` scripts in flight and a pending `load` count. **`<noscript>` subtrees are skipped** when collecting. Where scripts may run they hold only text (below); where they may not, nothing in them runs anyway.

**Fixed after review (`js-defect-j2-hook-review`, 2026-12-01).** An independent review of #40 found writes the charge missed and gaps in the rules above. Each fix has a test that failed before it (`script_tests.rs`, "fixes after review"):
- **Every write is charged and room-checked:** connected text (as fresh until the next cut check), comment text, inline style (by its serialised length, so rewriting a property does not add up), attributes. The probes had reached 30 MB and 10 MB on a 2 MB page heap.
- **Written bytes are per node** (`DomState::written`), counted while the node is connected and recomputed at every recount. Detaching a parsed subtree no longer subtracts bytes that were never added, and moving a subtree in or out is charge-neutral.
- **Parses are bounded before they run:** at most 10 000 nodes (2 per `<`), at most 256 levels deep (Blitz recurses on depth: 170 000 nested `<i>` overflowed the stack), and their worst-case charge must fit. The slots of a failed parse are counted.
- **Detached content loads nothing.** Blitz parses a fragment under the document, so the loads it queues while parsing detached content are ended with an error at once (no request is sent, nothing stays pending).
- **Template content** is charged and rooted when handed out, is never released on its own, and is dropped with its template. A deep clone gets its own copy of each template's content.
- `set_text` on an element is all or nothing: the new text node is made before the children go.
- **"No script runs if one was dropped" holds until `start`:** a later cut that drops a collected script before it ran turns the page's scripts off.
- **The 30 ms per tick covers every JS entry:** `run_tasks` gets what `start`, `on_response` and the event dispatches of the tick left (0 if none). Responses still go to the host when they arrive; section 1 has the host queue them as JS tasks, so that is the host's job.
- The room for the charge leaves space for the cut note (`cost::NOTE`).

**Open:**
- ~~The room for script-created nodes on cut pages (point 12)~~: settled by the one-budget amendment (section 4).
- `change` for selects and ranges waits for `eng-select-and-range-inputs`.
- ~~`<noscript>` content still shows on pages whose scripts run~~: fixed (`js-defect-noscript-shown`). The document's scripting flag (the Blitz fork's `DocumentConfig::scripting`) is set when the host runs scripts and the policy allows the page, decided before the parse as the HTML spec has it: `<noscript>` is then raw text (its `textContent` and `innerHTML` are its markup, nothing in it is fetched) and is not rendered. Otherwise it is markup and shown. A page whose scripts the cut turns off afterwards (a dropped script) keeps the flag, so it shows neither its scripts' work nor its `<noscript>` text.

## 12. Chunk 3 as built (`js-j2-quickjs-host`, 2026-12-01)

`QuickJsHost` in `crates/embedded-browser-js` (`src/host.rs`, `host/bind.rs`, `host/timers.rs`), with host tests through the real `Browser` and `FixtureNet` (`host/tests.rs`).

**API:** `QuickJsHost::new(HostOptions)`, `is_running()`, `heap_bytes()`. `HostOptions::new(&Limits)` takes `memory = js_heap` and the budgets of section 1: 2 s per script, 200 ms per callback, 5 s per page load, stop at 3 interrupts, 256 KB JS stack. A board writes `Browser::with_scripts(QuickJsHost::new(HostOptions::new(&config.limits)))`.

**As designed:**
- **Runtime and context per document:** made in `start`, dropped in `unload` and when the scripts are stopped. Persistent values (timers, wrappers, prototypes) are cleared before the context, then the runtime goes.
- **Entry guard:** every call into JS lends the core's `HostCx` to the bindings through a raw pointer that is reset when the entry ends (also on unwind). It calls `JS_UpdateStackTop` and arms the deadline, then runs the microtasks in the same budget. A test enters from 400 KB deeper than where the runtime was made and gets the same JS depth; without the call it fails at once.
- **Budgets:** per script, per callback, and per tick (`run_tasks` starts no timer after `budget_ms`). The load budget counts the time spent inside JS until the `load` handlers have run.
- **Stop policy:** out of memory (a null exception) runs a GC and stops the scripts if more than 75 % of `js_heap` is still in use; below that it is an ordinary logged error. Three interrupts or the load budget stop them too (both rules changed in section 16). Stopping logs one line (`js: scripts stopped (reason); the page stays static`), drops the context and leaves the document as it is.
- **Timers** (engine-free, `timers.rs`): engine clock, at most 256 (`setTimeout` then returns 0 and logs), at least 4 ms from nesting level 6, intervals at least 10 ms and rescheduled one period after they ran. `Browser::next_wake` returns the next one.
- **Console** goes to the board's logger: `log` and `info` as Info, `debug`, `warn` and `error` at their levels. Uncaught errors are logged as `js: uncaught Name: message`.
- **`JS_SetMemoryLimit(js_heap)`**, counted by the existing allocator hook.

**The probe's bindings** (chunk 4 replaces or extends all of them):
- One rquickjs class `Node` holds the handle and the node's listeners, which it reports to the cycle collector through `Trace`. Its prototype is picked by kind (`Node`, `Element`, `Document`) when the wrapper is made.
- Members: `nodeType`, `parentNode`, `textContent` (get), `querySelector`, `addEventListener`, `tagName`, `id`, `innerHTML` (get and set), `document.body`, the `document` global; `Event` with `type`, `target`, `currentTarget`, `defaultPrevented`, `preventDefault`, `stopPropagation`; the window's `addEventListener`.
- `DOMContentLoaded` fires at the end of `start` (at the document, bubbling to the window), `load` at the window only. Events run the target and bubble phases.
- Bindings are plain functions that find the host's state in the runtime's userdata: closures that capture it do not satisfy rquickjs's lifetimes.

**Size probe** (S3, `boards/s3-qemu-browser`, the production `js` image, `espflash save-image`):

| image | bytes | delta | left under 8 MiB |
|---|---|---|---|
| main (5ce85e6), `js`: engine and one eval | 8 148 800 | — | 239 808 |
| host wired into the `Browser`, no DOM or Event members | 8 251 216 | +102 416 | 137 392 |
| this chunk: host and the 15 probe members | 8 271 328 | +20 112 | **117 280** |
| the same plus 10 trivial attribute getters (measurement only, not committed) | 8 285 120 | +13 792 | 103 488 |
| main, `js-bench` (CI) | 8 377 936 | — | 10 672 |

- **The fixed cost is 102 KB, not 25–45 KB.** Section 8's "already linked" basis was wrong: `HostCx` holds `&mut dyn Dom`, so wiring any host links the whole 50-method facade and the Blitz code under it. Symbols, main to this chunk (+113 KB): core +29 KB (the facade, and the script paths now monomorphised for the host), blitz-dom +20 KB (`query_selector_in` 7 KB, the serializer 5 KB, `ElementData::clone` 5 KB, mutator paths), rquickjs glue +27 KB, the host +22 KB, hashbrown +8 KB.
- **Each member costs 1.35–1.4 KB, not 0.3–0.6 KB,** for the probe's mix (20.1 KB for 15) and for trivial getters alike (13.8 KB for 10). Each rquickjs function or accessor monomorphises its own code: for a trivial getter, 679 B of trampoline with the body inlined (`Function::new::<…>`) and 640 B of registration (`Object::prop::<…Accessor…>`).
- **`js-bench` no longer fits the S3.** Its suite adds 229 KB to the `js` image, about 8.50 MB with this chunk. So the S3 CI gate moved now (section 8 said "once J2 lands"): CI runs and size-gates the production `js` image on the S3 (the stack probe page, then the dashboard golden), and `js-bench` runs on the P4 QEMU only.

**Section 8 refitted** (the rest of J2, at 1.35 KB per member plus each phase's machinery):

| phase | estimate | basis |
|---|---|---|
| P1 host (built here) | **102 KB, measured** | host, facade and the Blitz code under it |
| P1 DOM core and events, the other ~85 members | 125–140 KB | 85 × 1.35 KB, plus anchors, sweep, inline handlers and the stub table (10–25 KB) |
| P2 network, ~60 members | 90–100 KB | 60 × 1.35 KB, plus the SSE parser and stream plumbing |
| P2 device WebSocket client | 10–60 KB | unchanged |
| P3, ~40 members | 55–60 KB | 40 × 1.35 KB, mostly trivial |
| bytecode cache | 3–6 KB | unchanged |
| **the rest of J2** | **285–365 KB** | against **117 KB left** |

**Verdict: the rest of J2 does not fit the S3's 8 MiB as designed,** by about 170–250 KB. P1 alone (125–140 KB) does not fit either. The P4 is not affected (1.2 MiB left with the engine). Chunks 4 and 5 wait for the owner. Options, with sizes:
- **Latin-1 fonts on the S3:** the core embeds the full Noto Sans Regular and Bold (408 KB); the Latin-1 subsets in `boards/p4-function-ev/assets` are 37 KB, so about −370 KB. Pages lose the glyphs outside Latin-1. This alone makes J2 fit, with about 120–200 KB to spare.
  *Chosen by the owner (2026-12-01) as about WGL4, built in `plat-s3-font-subset`: `crates/embedded-browser-assets/fonts-wgl4/` (172 KB), `fonts-wgl4` feature, S3 board only.*
- **Table-driven bindings:** one raw `JSCFunctionMagic` trampoline per signature, dispatching on a member number into engine-free Rust, and registration from a static table, instead of one rquickjs function and one generic registration per member. That removes the 640 B of registration and most of the 679 B trampoline: estimated 0.2–0.4 KB per member, so about 200 members would cost 40–80 KB instead of 270 KB. It changes how chunks 4 and 5 bind, not the seam, and needs a prototype before it is a number.
- **Image codecs on the S3:** JPEG (`zune_jpeg`, 85 KB) or PNG (`png`, 41 KB plus inflate), if a board can do without them.
- **QuickJS trims:** `JS_ComputeMemoryUsage` and `JS_DumpMemoryUsage` are 4.9 KB. The `printf` and `scanf` family (`_vfprintf_r` and `_svfprintf_r`, 22 KB; `__ssvfiscanf_r`, 7.5 KB) came with QuickJS by quickjs-emulated's attribution, so it saves up to about 30 KB if QuickJS is its only user (not checked against a no-JS ELF). BigInt is about 4 KB of symbols; cutting intrinsics needs a fork.
- **Fewer members on the S3:** without phase 3 (55–60 KB) or the WebSocket client.
- **Stylo tables** (`style` is 1.3 MB): no measured lever yet.
- `budget.toml` is unchanged; raising the S3's budget is the owner's call (ADR 0004).

**Stack high-water marks** (`uxTaskGetStackHighWaterMark`, printed by both boards):

| | P4 QEMU (`qemu js speed`, `-icount 0`) | S3 QEMU (`js`) |
|---|---|---|
| the engine without JS: the speed corpus (dashboard, article, links, bigpage, textpage) on the P4, the dashboard's load and render on the S3 (image without `js`, CI) | 54 KB | 55 KB |
| the stack probe page: a tap, a click handler recursing to the JS limit (653 deep on the P4, 627 on the S3), then `innerHTML` and `querySelector` at that depth | **284 KB** | **288 KB** |
| the same, then the dashboard's load and render | — | 288 KB |
| the committed probe page: the same, plus serialising a 200-deep hidden tree and matching a selector in it at the JS limit (CI, PR 44, with a 512 KB stack) | **456 KB** | **468 KB** |

The probe page is `testpages/js/stack-probe.html`: the deepest entry the design names, dispatch inside Blitz's event driver. Natives whose recursion grows with the tree's depth are what count: serialising 200 levels at the JS limit adds about 170 KB (about 0.85 KB per level). The parse bounds pages at 256 levels deep (#43), so the worst case is about 510 KB. On the host (MSVC) QuickJS's frames are about five times larger: 72 levels fit in 256 KB.

**Calls made here (deviations from the text above):**
1. **`ENGINE_STACK` is 768 KB on both boards, as planned, but for another reason.** The engine needs 54 KB without JS, not 512 KB. The room goes to native code that JS calls at its stack limit and that recurses with the tree: 456 and 468 KB measured for a 200-deep tree, about 520 KB at the parse's 256-level bound. That leaves about 250 KB. H1 confirms on RV32.
2. **The S3 gate moved in this chunk,** not in chunk 7 (above). The S3 board's `js` feature also wires the host into its `Browser`, which is part of chunk 7's board wiring: without it nothing links the host, and neither the size nor the stack could be measured. Its budgets are ten times the design's, because QEMU's wall clock runs 5–20 times slower than the chip's. The S3 `js` image no longer runs the one-eval check. The P4 keeps it, and runs the probe page through the core only in emulator builds with `speed` (which already link the core), so its hardware images do not grow.
3. **The budgets are `HostOptions`, not a core type.** `js_heap` and the time budgets reach the host through its constructor. The core is unchanged apart from a `test-clock` feature (`Browser::set_clock`) that lets the host's tests run timers on a virtual clock.
4. **The identity map is strong for now:** handle to a `Persistent` wrapper, cleared with the page. Chunk 4 makes it weak, with tree anchors (section 3).
5. **`on_response` does nothing yet:** no binding makes requests before chunk 5.
6. **No periodic GC and sweep yet** (section 3, chunk 4).
7. **A string as a timer callback** is not compiled: `setTimeout("code")` returns 0 and logs.

**Open:**
- The S3's room: the owner chose leaner bindings first (decision (d)). They are built (below) and not enough, so the font choice is open, and chunks 4 and 5 wait for it.
- `Limits::js_heap` on the S3: the board sets 1 MB against its 2 MB `page_heap` (since the S3 gate, 2026-12-01; docs/m1/heap.md), so a script page there is cut at 1 MB. Not measured with scripts: no gate row runs them on the S3 config. Chunk 7 sets the S3's own value.
- `budget.toml`'s comment on `s3-qemu-browser-js` still says js-bench; that file is the owner's.

### Leaner bindings and the S3 refit (`js-lean`, 2026-12-01)

The owner chose (2026-12-01, decision (d) below) to make the bindings leaner first, with no visible loss, and to look at fonts only if that is not enough. `budget.toml` stays.

**The binding pattern.** Chunks 4 and 5 bind every member this way (`host/table.rs`, members in `host/bind.rs`):
- **One table.** Every member is a row of the static `bind::MEMBERS`: the object it sits on (`On`), its name and its shape. The rows for each object are contiguous. `table.rs` turns them into QuickJS's own `JSCFunctionListEntry` rows at compile time and registers each object with one `JS_SetPropertyFunctionList` call. Methods are created lazily, on first read.
- **Three trampolines.** `get`, `set` and `call` (`JS_CFUNC_getter_magic`, `setter_magic` and `generic_magic`) serve every row. QuickJS passes the row's index back as `magic`. The trampolines are the only `extern "C"` code. They borrow `this` and the arguments, turn an error into a pending exception, and keep a panic for the host to resume after the entry.
- **Facade rows first.** A member that only reads or writes its node through `Dom` is a plain function over the facade, `Read::Str`, `Read::Node`, `Read::Int`, `Write::Str` or `Method::StrToNode`, for example `Read::Node(|d, n| d.parent(n))`. The trampoline finds the node, lends the facade and converts the result. A reflected attribute (`Member::reflect`) is data only.
  - A new signature gets one new variant and one match arm in the trampoline, never per-member glue.
  - A wrapper without a node reads as `""`, `null` or `0`, and writes nothing. A non-wrapper `this` is a TypeError.
- **`Js` rows for the rest** (wrappers, listeners, events, timers, network objects): a body `fn(&Ctx, &Value) -> Result<Value>` (`Read::Js`) or `fn(&Ctx, &Value, &Argv) -> Result<Value>` (`Member::call`).
  - It reaches the facade through `on_node` / `on_node_mut`, which go through one out-of-line `visit`.
  - Arguments come from `Argv` (`string`, `number`, `function`, `get`), not from rquickjs's `FromJs` parameter lists.
- **Not allowed:** `Function::new`, `Accessor`, `Object::prop` or `#[rquickjs::function]` per member, and generic helpers that a member body instantiates. Each of these monomorphises code per member, which is what cost 1.35 KB in chunk 3.

**Measured** (S3 production `js` image, `espflash save-image`, built in CI on the measurement-only PR #47):

| image | bytes | delta | left under 8 MiB |
|---|---|---|---|
| main (f0d6d46, CI): chunk 3's 15 probe members, plus 11 timer and console functions | 8 283 152 | — | 105 456 |
| the same 26 members as table rows (measured on a7e3145, 8 282 528 → 8 266 064) | | −16 464 | |
| facade rows for the members that only use the facade | 8 265 744 | −944 | 122 864 |
| QuickJS with `NDEBUG` on the devices (below) | 8 229 088 | −36 656 | 159 520 |
| facade access out of line (`visit`): this PR, on f0d6d46 | 8 228 576 | −512 | 160 032 |

In all, −54.6 KB: 17.9 KB from the bindings and 36.7 KB from `NDEBUG`. KB here is 1000 bytes, as in the rest of section 12.

**Main has since grown.** On main b165523, the raster speed work (#41) added 15.6 KB. There, main's `js` image is 8 298 752 B, which leaves 90 KB. This PR's image is 8 244 272 B, which leaves **144 KB**, and the refit below is against that.

**Per member**, the slope between 20 and 40 added trivial `Element` getters on this PR:

| row kind | per member | chunk 3 |
|---|---|---|
| reflected attribute (`Member::reflect`) | 67 B | 1.35–1.4 KB |
| facade row (`Read::Str(\|d, n\| d.attr(n, "…").unwrap_or_default())`) | 130 B | 1.35–1.4 KB |
| `Js` row with its own body (`on_node`, then a string) | 360 B (534 B before `visit`) | 1.35–1.4 KB |

A row is QuickJS's 16 B entry, our `Member` and its name; the rest is the member's own code. The `Js` figure assumes the discipline above: shared work (finding the node, the host state, conversions) stays in out-of-line helpers. The same body cost 534 B while `on_node` was inlined into each member.

**The fixed cost is about 91 KB and does not shrink with the bindings.**
- *Measured:* QuickJS with one eval and no host is 8 117 840 B. The host with an empty member table is 8 208 672 B, so the host costs 90 832 B. Chunk 3's 102 KB included the 11 timer and console functions at 1.35 KB each, so like for like the fixed cost is about the same.
- *Where it goes* (symbols, no-JS image to the first table-driven build, 26 members included):
  - the core, +41 KB: the facade, plus `Browser::tick` and the event paths monomorphised for the host, with no duplicate instance;
  - blitz-dom, +20 KB;
  - the host, +24 KB;
  - hashbrown, +11 KB;
  - the rest of rquickjs, +8 KB.
- *Does `dyn Dom` link the whole facade?* Yes. With every facade method the probe does not call stubbed (a measurement-only build), the image is 36 KB smaller: 34 KB of symbols, 23 KB of them in the core and 6 KB in blitz-dom. Chunks 4 and 5 bind nearly all 50 methods, so feature-splitting the facade, making it lazy or adding `#[inline(never)]` shims would only defer that cost. It would not save it, and it is not counted in the refit.
- *Small levers, not taken:* five hash-table instantiations at about 1.5 KB each.
  - Two are rquickjs's own `TypeId` maps, and one is the core's `NodeId` map.
  - The timer map could be a `Vec`, at most 256 entries, saving about 2 KB.
  - The identity map is chunk 4's rework anyway.

**Trims:**
- **QuickJS's dump code and asserts, −36.7 KB, done.**
  - rquickjs-sys compiles QuickJS without `NDEBUG`, so `ENABLE_DUMPS` keeps all the dump code reachable behind runtime flags: `JS_ComputeMemoryUsage` (3.5 KB), `JS_DumpMemoryUsage` (1.3 KB), `dump_byte_code`, `JS_DumpObject` and the rest, 9.4 KB in all. Its 141 `assert()`s stay compiled in as well.
  - `crates/embedded-browser-js` now enables rquickjs's `disable-assertions` (which defines `NDEBUG`) for `target_os = "espidf"` only. Host builds and tests keep the asserts.
  - *A call made here, for the owner to veto:* with `NDEBUG` a broken QuickJS invariant is no longer caught on the device. All 164 `assert()`s in the four compiled C files are side-effect-free checks, so behaviour is otherwise unchanged. Without `NDEBUG` this PR's image would be about 8 281 000 B (107 KB left on today's main).
  - Nothing used the dump code. The stop rule reads the JS heap from the counting allocator (`alloc.rs`, `Engine::heap`), not from `JS_ComputeMemoryUsage`, and that counter is the cheap live figure a dynamic JS limit can read on every entry.
- **`printf` family: nothing to gain.** `_vfprintf_r` (11.4 KB) and `_svfprintf_r` (11.2 KB) are in the image without JS too: ESP-IDF's logging, lwIP and `esp_http_client` use them.
- **`scanf` family: about 10 KB, open.** `__ssvfiscanf_r` (7.5 KB), `siscanf`, `tzset` and `localtime_r` are only in the `js` image. QuickJS's `getTimezoneOffset` calls `localtime_r`, and newlib's `tzset` parses `TZ` with `siscanf`.
  - Cutting them needs a QuickJS patch: UTC on the devices, which have no `TZ` set today.
  - The cost of that patch is a fork, and a board that later sets `TZ` would lose local time in `Date`.

**Stack:** unchanged by the trampolines. With this PR's final code (CI on 980c7d3), the probe page reached 650 deep on the S3, using 468 KB of 768 KB, and 650 deep on the P4 QEMU, using 455 KB. Chunk 3 measured 468 and 456 KB.

**Section 8 refitted again** (the rest of J2, from this PR's per-member costs; each phase's machinery as in chunk 3's refit):

| phase | estimate | basis |
|---|---|---|
| P1 host | built, in the image | fixed 91 KB, above |
| P1 DOM core and events, ~85 members | 28–62 KB | 55 facade or reflected rows at 0.07–0.13 KB plus 30 `Js` rows at 0.36 KB (all 85 as `Js` rows: 31 KB); about 10 new facade shapes at 0.3–0.6 KB; anchors, sweep, inline handlers and the stub table 10–25 KB |
| P2 network, ~60 members | 31–41 KB | 60 `Js` rows at 0.36 KB; SSE parser and stream plumbing 9–19 KB |
| P2 device WebSocket client | 10–60 KB | unchanged: `esp_websocket_client` 10–20 KB, `tungstenite` 40–60 KB |
| P3, ~40 members | 10–20 KB | stubs as reflected-size rows, the rest `Js` rows; storage and location code 1–6 KB |
| bytecode cache | 3–6 KB | unchanged |
| **the rest of J2** | **82–189 KB** | against **144 KB left** |

**Verdict: J2 still does not fit the S3 with the 64 KB margin.**
- *By the estimate:* even the low end leaves only 62 KB, just under the margin. The midpoint (135 KB) leaves 9 KB. The high end is 45 KB over, which is 109 KB short of the margin. The WebSocket client decides most of the spread: with `esp_websocket_client` the range is 82–149 KB, which goes from 5 KB over to 62 KB left.
- *Chunks 4 and 5:* they keep waiting, now for the font choice (`js-decide-j2-s3-fonts`), as the owner asked.
- *Font options* (Noto Sans Regular and Bold, both weights, measured with `pyftsubset`, layout features kept; the full fonts are 408 KB). Each one makes J2 fit with the margin at the high end:

| S3 font coverage | size | saves | pages lose |
|---|---|---|---|
| Latin-1 and general punctuation (the P4's subset) | 39 KB | 368 KB | every letter outside Western European Latin |
| Latin Extended-A and B, punctuation, currency, letterlike symbols | 93 KB | 314 KB | Greek, Cyrillic, Vietnamese and the rest |
| the same plus Greek, Cyrillic, arrows, math operators, geometric shapes (about WGL4) | 172 KB | 235 KB | Vietnamese, IPA, the rest |

- *Other levers* (section 12 above): the `tzset` patch (about 10 KB), one of the image codecs, or fewer P3 members on the S3.

## 13. Chunk 5 as built (`js-j2-network-apis`, 2026-12-01)

P2 in `crates/embedded-browser-js/src/host/net.rs` and `host/net/{pairs,urls,http,stream,sse}.rs`, with the core's host routing wired in.

**Core seam (the part chunk 1 left to this chunk):**
- `Browser` owns a `Routes`; `net!` wraps the cache in a `RouteNet`. `EngineNet` (the engine's net) now carries `fetch_host`, `next_host` and `clear_host`; the old store-only trait is `StoreNet`. `js.reqs` and the per-call id set are gone: host completions leave `poll` and are drained from `Routes::next` in `tick`, the stale and other-origin checks stay in `script_response`.
- `HostNet` gains `open`, `send`, `close` and `page_url`; `ScriptHost` gains a defaulted `on_stream`. `open` applies `fetch`'s rules (page origin, `ws:` as `http:`, `same_origin`, forbidden headers); a `Net` without streams gives `Unsupported`.
- `tick` drains `poll_stream` after the host completions. The page's open streams are kept in `js.streams` (WebSocket flag); events for other ids (a closed WebSocket's last `Closed`, the previous page) are dropped. Navigation cancels the host's requests (`clear_host`) and closes the streams (1001).
- `engine.rs` changes are call-site types (`load`, `back`, `start_document`, `navigate` take `EngineNet`) and the drain and navigation lines.

**Host:**
- **One class, table rows.** Every interface is a `Native` (an enum of its state plus the listeners of an event target) and every member a row of `net::MEMBERS`; `table.rs` gained three row shapes: `Ctor` (`JS_CFUNC_constructor_magic`), `Const` (`JS_DEF_PROP_INT32`) and `Write::Js`. `on*` handlers are plain properties read when an event fires, not rows. Events are plain objects (`type`, `target`, `currentTarget`, ...) with fields set by the event's maker.
- **Queue.** `on_response` and `on_stream` only queue; `run_tasks` runs one item per JS entry (then timers), so the tick's budget holds. A stream's queued events are bounded at 64 KB: past it the host closes it with 1009 and delivers a synthetic `Closed` (a WebSocket closes with 1009, an EventSource reconnects). XHR timeouts and EventSource reconnects are due items on the engine clock and feed `next_wake`.
- **Rooting.** An object is held by a `Persistent` only while its request or stream is in flight (or a reconnect or timeout waits); `NetState::clear` drops all before the context. When the stop policy drops the page, its requests are cancelled and its streams closed.
- **Bodies** are kept as bytes and counted in the JS heap's meter while the response object lives; a response that does not fit fails as a network error.
- **EventSource:** the parser (`sse.rs`) is engine-free and tested for chunks split inside a character and between CR and LF, BOM, comments, multi-line data, `id` and `retry`. A line or an event's `data` past 64 KB drops that event; `retry` is capped at 1 hour. Reconnect after `retry` (3 s default) with `Last-Event-ID`; a refused open, a status other than 200 or another content type fails for good (`error`, `readyState` 2, no retry).
- **Members built:** `URL` (href, origin, protocol, username, password, host, hostname, port, pathname, search, hash with setters, `searchParams` live, `toString`, `toJSON`), `URLSearchParams` (append, delete, get, getAll, has, set, sort, toString, forEach, keys, values, entries, size, iterable), `Headers`, `FormData` (also from a form), `fetch`, `Request` (url, method, headers, signal), `Response` (ok, status, statusText, url, headers, bodyUsed, text, json, arrayBuffer, constructor), `AbortController`, `AbortSignal` (aborted, reason, throwIfAborted, `abort` event), `XMLHttpRequest` (all of section 5's list), `EventSource`, `WebSocket`.

**Calls made here (deviations):**
1. **Not built:** `Response.clone`, `Blob` bodies and `binaryType = "blob"` (a binary message always arrives as an `ArrayBuffer`), `AbortSignal.timeout` and `.abort`, `Request.clone` and bodies on `Request` getters, XHR `responseXML`, `overrideMimeType` (accepted, no effect), synchronous XHR (logged, runs asynchronously), `FormData` entries beyond strings (no files), `dispatchEvent` options and `once`/`capture` listener options (ignored).
2. **Events are plain objects, not `Event` instances.** `instanceof Event` is false for them; chunk 4's event classes can take over by setting the shared prototype's parent. Handler properties read as `undefined` (not `null`) before they are set.
3. **Subclassing** (`class X extends Headers`) gets the default prototype.
4. **`Headers`** hides `set-cookie`; iteration combines repeated names and sorts, as in browsers.
5. **`HostNet::page_url`** was added so the host can resolve URLs (`EventSource.url`, `WebSocket.url`); chunk 6's `location` can use it.
6. **Refused requests** are logged once per page and reported as the web API would (fetch rejects with a `TypeError`, XHR fires `error`, a WebSocket `error` then `close` 1006), asynchronously.

**Tests:** `host/net_tests.rs` (fixture `Net`: URL, pair lists, fetch, abort, XHR, EventSource, WebSocket, queue overflow, navigation), core `stream_tests.rs` (routing, origin rule, navigation), and `embedded-browser-sim/src/js_e2e.rs` (EventSource, WebSocket and fetch over real sockets with `SimNet`).

**Flash (S3 `js` image, CI of PR 63, `espflash save-image`; attribution from `nm -S` of the CI ELF against main's, by symbol):**

| | image | delta over main (8 011 664 B) | left under 8 MiB |
|---|---|---|---|
| first build | 8 148 480 B | +136 720 B | 240 128 B |
| after the trim pass | 8 115 872 B | **+104 208 B** | 272 736 B |

By crate (first build, symbol sizes): the host's own code +91.7 KB (bodies of the member functions, and the queue handler `run` with the event handlers inlined, 12 KB), core +10 KB (slice sort for two `sort_by` instances 6.6 KB, `hashbrown` tables for three id maps 4.5 KB), `embedded_browser` +6.6 KB (the routing layer and `HostIo`; `RouteNet::poll` inlines the cache's, which shrank by 9.8 KB), `rquickjs_core` +4 KB, `url` +1.9 KB. The trim pass: one getter for all plain fields (`field`/`fld!`, a row is a few bytes instead of 250), list-backed id maps in the host and the core (no `hashbrown` instances), an insertion sort instead of `sort_by`, out-of-line variant checks (`expect`), no URL setters except `href`, `pathname`, `search` and `hash`, and no `Response` constructor (`new Response(...)` now throws). That is **-32.5 KB**. It is still about 2.5 times the 31-41 KB estimate of section 12: the estimate priced 60 members at trivial bodies, and what is left is logic (XHR's state machine, fetch's body and init handling, FormData from a form, the two stream state machines). Candidates for further cuts, none used by the corpus: the `Request` class (2.6 KB), `dispatchEvent` (0.7 KB), the `href`, `pathname` and `hash` setters (2.5 KB).
## 14. Chunk 4 as built (`js-j2-dom-bindings`, 2026-12-02)

Wrappers, anchors and the sweep in `host/node.rs`; DOM bodies in `host/dom_api.rs`; events in `host/events.rs`; the style, dataset and class-list views in `host/views.rs`, `el.attributes` and `Attr` in `host/attr.rs`, `getComputedStyle` in `host/computed.rs`, the `Date` zone hook in `host/date.rs`; the stub table in `host/stubs.rs`; the CSSOM in `host/cssom.rs`; `MutationObserver` in `host/mutation.rs`; form submission and `click` in `host/form.rs`; the registration lists (`MEMBERS`, `IFACES`) in `host/bind.rs`. Later modules: the window's view, `matchMedia`, `requestIdleCallback` in `host/timers.rs`, `EventTarget` in `host/node.rs` and the window's rows in `host/window.rs`, the document's and elements' extras (cookie, `currentScript`, geometry) and the made documents in `host/document.rs`, `performance` in `host/perf.rs`; `IntersectionObserver` and `ResizeObserver` in `host/observe.rs`; `TextEncoder` and `TextDecoder` in `host/encoding.rs`. Tests in `host/tests/dom.rs`.

**As designed (section 3):**
- **One wrapper per node,** an rquickjs class (`NodeObj`) with a prototype per interface (`IFACES`: the section 3 chain, plus `HTMLTextAreaElement`, `HTMLOptionElement`, `CharacterData`, the event interfaces and `DOMParser`; `Blob`, `File`, `ShadowRoot` have no instances).
- **The identity map is weak:** handle to the raw object and a serial; the wrapper's finalizer removes its entry. Neither the map nor a wrapper is borrowed across a JS allocation or a `Value` drop, since either can run a finalizer.
- **Tree anchors:** a wrapper references its tree's anchor (the document's wrapper, which the host roots, or the detached root's wrapper) and the anchor its members, both reported through `Trace`. A root anchors itself with no edge (`anchor: None`), so a throwaway `createElement` is freed by reference counting alone.
- **Anchors move at mutation time** (`adopt`): inserting a detached root moves its anchor's member list; any other move walks the moved subtree (iteratively: it runs at the JS stack limit). A subtree that becomes detached with no wrapper in it is released at once.
- **Listeners and handlers are JS data** on the wrapper (`NodeObj::data`), so the cycle collector sees them. Test: `a_cycle_through_a_listener_does_not_keep_a_detached_tree` (300 turns of detached trees whose listener closes over them, on a 2 MB page, no `RangeError`).
- **The sweep** runs after each entry batch (end of `start`, of each dispatch, of `run_tasks`) and after the GC in the retried-write path (`table.rs`). Every node JS created or detached is noted; a detached root without a wrapper is released, and forgotten whatever `release` returns. By the anchor rule a wrapper anywhere in a detached tree implies one on its root, so the check is a map lookup.
- **Periodic GC:** every 10 s of engine clock in which an entry ran, `run_tasks` collects, drops dead handles from the document anchor, and sweeps. `next_wake` does not report it, so an idle page sleeps.
- **Stopping the scripts** releases every detached root they made (section 4).
- **Events:** capture, target and bubble over the window, the document and the path; `once`, `capture`, `handleEvent` objects, `stopPropagation`, `stopImmediatePropagation`, `dispatchEvent`, `Event` and its subclasses constructible (init fields beyond `bubbles` and `cancelable` become own properties, so `CustomEvent.detail`, `MessageEvent.data` and `ProgressEvent` need no rows). Core events get `clientX`/`clientY`/`button` or `key`; focus, blur and `load` do not bubble.
- **Inline handlers** are compiled on first dispatch with the page's original `Function` as `function (event) { with (document) with (this.form || {}) with (this) { ... } }`, cached on the wrapper by source; a property set from JS overrides them; `return false` prevents the default. `<body onload>` serves the window's `load`.
- **Stub-and-log:** `Element.animate`, `getContext` and `validity` give one deep stub (a proxy over a constructible native function: any call, construction or member read gives it again; symbols and `then` read as `undefined`, so `instanceof` and `await` behave); `IntersectionObserver`, `ResizeObserver`, `MutationObserver`, `matchMedia` and `getComputedStyle` are real (docs/js/web-apis.md); `willValidate`, `checkValidity`, `reportValidity`, `setCustomValidity`, `validationMessage`, `selectionStart`/`End` give constants. Each logs `js: NAME is not supported (stub)` once per page. Unknown globals stay `undefined`.

**The shared budget (section 4):**
- **Wrapper bytes outside the JS heap are metered.** The class cell, its map entry and its member entry live in Rust's heap; each wrapper adds `WRAPPER_BYTES` (computed with `size_of`: about 186 B on 32-bit targets, 250 B on x86_64) to the `JsMeter`, and a wrapper that does not fit is refused as out of memory. So the invariant ledger + live JS bytes <= `page_heap` covers them, and `querySelectorAll('*')` on a page at the cut is bounded by the room.
- **Tests:** `many_wrappers_nodes_and_strings_stay_within_the_shared_budget` (300 wrappers, nodes with 2 KB attributes and 8 KB strings on a 3 MB page until refused) checks `used <= limit` after every facade write and every wrapper (`check_budget`, test builds), and `a_dom_write_refused_for_room_is_retried_after_a_gc` still passes.

**Calls made here (deviations from the text above):**
1. **Collections are static arrays** (`childNodes`, `children`, `querySelectorAll`, `rows`, `elements` with named entries), as M0's stub had them. No `item()`, no liveness.
2. **`DOMParser.parseFromString`** returns a made document: a detached root over `<html>`, `<head>` and `<body>` in the page's arena (see `docs/js/web-apis.md`, made documents; it was a fragment standing in for `body` before). htmx's `makeFragment` paths (`doc.body`, `doc.querySelector('template').content`) work on it.
3. **Handler properties run before the listeners** of the same target and phase, not at the position of their first assignment.
4. **Form controls share a prototype with no global** (`name`, `type`, `value`, `disabled`, `form`, the validation stubs), between `HTMLElement` and `HTMLInputElement`, `HTMLSelectElement`, `HTMLTextAreaElement`, `HTMLButtonElement`, `HTMLOptionElement`, so a `<div>` has no `value`.
5. **Inline style is not reflected in the `style` attribute** (Blitz keeps it apart): `getAttribute('style')` misses script-set properties; `style.cssText` has them.
6. **Only the phase 1 list and what the M0 logs show,** to save flash: no `nodeName`, `ownerDocument`, `hasChildNodes`, `replaceWith`, `toggleAttribute`, `getElementsByTagName`/`ClassName`, `lastElementChild`, `previousElementSibling`, `Event.eventPhase`/`isTrusted`/`timeStamp`/`srcElement`, `style.setProperty`/`getPropertyValue`/`removeProperty`, `classList.replace`/`item`, reflected `href`, `title`, `action`, `method`, or handler properties beyond `onclick`, `onchange`, `oninput`, `onsubmit`, `onload`, `onerror`. Also not here: form named access on the form itself (`form.fieldName`; `elements.fieldName` works), `select.selectedIndex` and `options`, `nodeValue`, `click()`; and the P3 members (`focus`, `blur`, `getBoundingClientRect`, `location`, `localStorage`), chunk 6's. Each is a row and a few lines when a page needs it.
7. **QuickJS-ng already defines `queueMicrotask` and `performance`** on the global, so they are not rows. A table row with a name the global already has aborts (`JS_DefineAutoInitProperty`): rows on the global must not repeat QuickJS's own globals.
8. **rquickjs 0.14's exotic `set_property` takes ownership of the value,** which QuickJS frees again afterwards. The view class takes one extra reference to balance it (`views.rs`).
9. **Constructors** are one more trampoline (`table::construct`, `JS_CFUNC_constructor_magic` over `IFACES[magic].ctor`), made eagerly with `JS_SetConstructor`, since lazily defined functions would get no `prototype`.
10. **`clientX` and `clientY` are page coordinates** (the core's `DomEvent::point`), not viewport ones; they differ once the page scrolls.
11. **A template's content keeps its template:** the content's wrapper holds the template's wrapper (JS data), since the core frees content only with its template; otherwise the sweep could free a template whose content JS still reaches (`template_content_keeps_its_template_while_js_reaches_it`).
12. **Fallible steps come first:** the wrapper that will anchor a moved subtree is made before the tree changes, so an out-of-memory error cannot leave wrappers in a tree whose root has none.

**The dashboard (`testpages/js/dashboard`):** `the_dashboard_renders_its_cards_from_the_template_and_their_toggles_work` runs the committed `dashboard.js` with a small prelude standing in for `location`, `localStorage`, `fetch` and `WebSocket` (phases 2 and 3). `render()` clones the template card four times; the cards carry their ids, `data-entity`, states, the `on` class and the 50 % opacity; after a collection, a tap on Ceiling's Toggle runs the listener added inside the clone and posts `light/toggle`. Tasmota and ESPHome need fetched scripts and phase 2, so they are chunk 6's.

**S3 flash** (production `js` image, `espflash save-image`, CI):

| image | bytes | delta | left under 8 MiB |
|---|---|---|---|
| main 2e63a3d (chunk 5 merged), `js` | 8 116 016 | — | 272 592 |
| this chunk, merged with it | 8 220 944 | **+104 928** | **167 664** |

- **Over the per-phase estimate.** Section 12 refitted P1 DOM core and events at 28–62 KB; this is 105 KB. Trimming the members beyond the phase 1 list and the M0 logs, one classList body, untyped property helpers and sorted handle sets saved little (the image before them was within 4 KB). The symbols (an ELF diff against main, measurement-only PRs #66 and #67) spread the cost over about 100 bodies at the expected 0.3–0.4 KB, plus about 40 KB of machinery the estimate put at 10–25 KB: event dispatch and listener lists (22 KB in `events`), the anchors and sweep (11 KB in `node`), the views (16 KB with the exotic class's vtable), and `ScriptHost::start` (9 KB) no longer inlined into `tick`.
- **J2 still fits with the margin.** What is left after chunks 4 and 5 refits at 23–86 KB (P3 10–20, the device WebSocket client 10–60, the bytecode cache 3–6), so 82–145 KB stay free against the 64 KB margin.
- **Levers if needed** (not taken, they change the design): one `EventTarget` for DOM and network objects (both chunks carry listener code now), or moving glue such as classList and the `append` family into a small JS prelude (flash for heap and compile time on every page; the owner's call, since section 2 keeps web-API logic in Rust).
- **Stack:** the probe page reaches the same depth, 468 of 768 KB on the S3.

**Open:**
- Form named access, `select` members and the P3 members (chunk 6, as the corpus needs them).
- Chunk 5's targets keep their own listener lists and plain event objects (section 13). Merged here: their event prototype's parent is the DOM's `Event` prototype, so `instanceof Event` holds, and their fields are own data properties (the parent has getters of those names; `network_events_are_instances_of_event`). One `EventTarget` for both would save flash; not done here.

## 15. Chunk 6 as built (`js-j2-corpus-soak`, 2026-12-02)

P3 in `crates/embedded-browser-js/src/host/web.rs` (rows `web::MEMBERS`, a third list after `bind::MEMBERS` and `net::MEMBERS`), the replayer in `src/replay.rs`, the corpus and soak tests in `host/corpus_tests.rs` and `host/soak_tests.rs`, the P3 tests in `host/tests/web.rs`, and the script rows of the heap-cap gate in `tools/measure/src/heap_script.rs`.

**Core (additive):**
- `HostNet::navigate(url)` and `HostNet::back()`. The request is kept in `JsPage::nav` and runs at the end of the tick's `run_scripts`, through the engine's own `navigate` (a link click's path) and `back`. Only `http`, `https` and `file` URLs count, any origin. Test: `the_host_navigates_after_its_call_and_goes_back`.

**P3 members built (section 5):**
- `location` (an accessor on the window, so `location = url` navigates; also `document.location`): `href` (set navigates), `origin`, `protocol`, `host`, `hostname`, `port`, `pathname`, `search`, `hash` (set changes the fragment, nothing loads), `assign`, `replace`, `reload`, `toString`. It is read from `HostNet::page_url`, as `history` last set it.
- `history`: `length`, `state`, `pushState`, `replaceState` (same-origin URLs only, else `SecurityError`), `back`, `go(n)` for a negative `n`.
- `localStorage` and `sessionStorage`: `getItem`, `setItem`, `removeItem`, `clear`, `key`, `length`; a `QuotaExceededError` at 64 KB per origin (keys and values, plus 64 bytes per item for its list entry and string headers). One implementation, two backings:
  - `localStorage` on a browser with a `BlobStore` is one blob per origin under `ls.<origin>`, the origin's bytes outside `[0-9a-z.-]` written as `_` and two hex digits (a store's keys are `[0-9a-z._-]`). Each call reads (and a change writes) the whole blob: no copy is kept in RAM. The store may drop it at any time (`BlobStore`), and the page then sees an empty area.
  - `sessionStorage`, and `localStorage` with no store, live in memory in the host, per origin, across pages (a navigation keeps them; the host's end drops them): at most 128 KB of items in all, past which a `setItem` fails with the quota error (there is no eviction); an emptied area is dropped.
- `CSS.escape` (CSSOM's serialisation), `XPathEvaluator` (`createExpression`, `evaluate`, and an empty result: `iterateNext()` is `null`, `snapshotLength` 0) and `document.evaluate`, `navigator.userAgent`, `language`, `onLine`, `requestAnimationFrame` and `cancelAnimationFrame` (a 16 ms timer), `Node.TEXT_NODE` and the other type constants (on the constructor and the prototype).
- Elements: `getBoundingClientRect` (the last layout's border box; an element laid out inside its parent's inline layout, such as a plain `span`, has no box of its own and reads its last block box or zeros, not its line fragments), `focus`, `blur`, `scrollIntoView` (a logged stub: the facade has no scroll call).
- `select`: `value`, `selectedIndex`, `options`; `option`: `value`, `selected`, `text`, `index`. A select's state is the `selected` attribute of its options, the last one that has it, else the first. Setting `value` to what no option has leaves the first option selected (a browser selects none).
- **Form named access:** `form.fieldName`, a list for several controls of one name. `HTMLFormElement.prototype` inherits from a proxy over an empty object that inherits from `HTMLElement.prototype`. The proxy's `get` trap asks `Reflect.get(target, key, receiver)` first; only an `undefined` answer goes to the form's controls (matched by `name`, else `id`). So `instanceof`, every member and every expando are as before, a control named `id` or `remove` does not shadow the member (a browser lets it), and the selector query runs only for a name that nothing else has. Bare names in inline handlers do not see the form's controls: `with (this.form)` asks `has`, which the proxy has no trap for (Tasmota's `value` is the input's own).
- **`Symbol.toStringTag` on every interface:** `String(event)` is `[object Event]`. This is Tasmota's first request: `la` is the `load` listener and takes the event as its suffix, so a browser requests `.?m=1[object Event]` (M0's stub made it `[object Object]`).
- `document.activeElement` is the body after `blur()` (Blitz reports the root when nothing has focus).

**Not built:** `innerWidth`, `innerHeight`, `devicePixelRatio` (the facade has no viewport), `Storage`'s named properties (`localStorage.theme`) and the `Storage` global, `popstate`, `history.forward`, `click()`, `XPathResult`, `performance.now` on the engine clock (QuickJS's own, on the wall clock). `fetch` and XHR resolve relative URLs against the page, not against a `pushState` URL.

**The corpus (`host/corpus_tests.rs`):**
- **Replayer (`replay.rs`, feature `replay` and tests, not in the firmware):** a `Net` over an item's `fixtures.json`, with the M0 harness's semantics: HTTP by substring and method (a leading `.` of a pattern is dropped, since requests are resolved: `.?m=1` is `/?m=1`), WebSocket replies by pattern with `$ID`, SSE rows as `text/event-stream` bytes, files served by exact URL (or read when asked and cut at `max_bytes`, for `tools/measure`), outages (requests that hang, then fail), `pulse()` (the server's periodic messages again) and `drop_streams()`. The fixtures are parsed by a 60-line JSON reader, since `serde_json` is not in the lock file.
- **Phases as M0's:** load, 10 s of timers and network on the virtual clock, a tap on every element with a click handler (real touch events at the element's last layout), then a value and `change` for the select and the slider, which Blitz cannot operate. Oracle: the requests in the order each first appeared (M0's network log; polls repeat as often as the timeline lets them), no JS error, no `console.error`, and the DOM the fixtures imply.
- Tasmota's and ESPHome's scripts are read from `testpages/fetched` when it exists; the tests print a message and pass without it. CI fetches them (`tools/js-spike/fetch_corpus.py`, pinned and checked) so the tests run there.
- **Found by the run, now fixed:** `Node.TEXT_NODE` was missing (htmx tested `child.nodeType !== Node.TEXT_NODE`, so it processed text nodes and threw on every swap); `String(event)` was `[object Object]`; a form control had no `form.fieldName`.
- **Results (every item: no JS error, no `console.error`, the DOM below):**

| item | requests (first-seen order, as M0's log) | DOM at the end |
|---|---|---|
| dashboard | `GET /api/states`, the socket (auth, then `subscribe_events`), `POST light/toggle`, `POST switch/toggle`, `GET /api/states` again from the Refresh button's inline `onclick` | five cards (the fifth from the pushed `state_changed`), `#conn` online, theme in `localStorage` and `body.dark` |
| htmx | `GET /status` (5 to 7 polls in 10 s), `POST /door/toggle`, `GET /details`, `POST /setpoint` with `temp=21` | the status swapped in, the out-of-band `#alerts`, `#details` replaced by the list, `#result` "Setpoint saved" |
| Tasmota | `GET /?m=1[object Event]`, polls of `/?m=1` every 2.3 s, `d0=42` from the slider's inline `onchange` (`value` is the input's), `o=1`, `o=2` from the buttons' `onclick` | `#l1` with the four rows of the fixture, controls named after their ids by `jd()` |
| ESPHome v1 | the `EventSource` on `/events`, `POST` relay, lamp (percent-encoded), blind open and close, and `select/mode/set?option=Manual` | the five state rows (both id forms, `CSS.escape` in the selector), the log with three coloured spans and the plain line |

**The soak (`host/soak_tests.rs`):**
- **What it does:** a day is 24 periods of an hour of virtual time. Each minute the replayer pushes its periodic messages (`pulse`: the SSE rows, the WebSocket's event replies), a tap lands every ten minutes (real touches), and from minute 30 of every hour for two minutes the network is out (requests hang, then fail with a reset; streams drop, so the dashboard's socket reconnects after 5 s and EventSource after its `retry`). At the end of each period the host collects and reads: wrappers, detached roots, listeners (the ones that were not removed, on all wrappers and the window), timers, open requests and streams, the JS heap by QuickJS's count, the meter (heap plus wrappers and bodies), and the page's node count.
- **Flat means equal after the first period:** every count except the heap and the meter must not move at all; the heap and the meter may move by 5 % and 16 KB.
- **What "nodes" is:** the laid-out tree (`page_counts`), not Blitz's slab. Nodes that scripts detach are covered by the detached-roots count and by the meter, which includes the charge; a leak of detached nodes would show in them (and in the 8 MB room, which the dashboard's and Tasmota's day would have exhausted).
- **Cost:** a day takes about 5 minutes for the four items in a release build, and the better part of an hour in a debug build (each timer wake is a tick with a style and layout pass). So `cargo test` runs the same code for five periods of six minutes (22 s, debug), and CI's `js-soak` job runs `EB_SOAK=day` in release. That job runs Tasmota and ESPHome too (it fetches their scripts).
- **Results (CI, release, 24 periods):**

| item | wrappers | listeners | timers | streams | detached roots | JS heap after a collection | nodes |
|---|---|---|---|---|---|---|---|
| dashboard | 25 | 4 | 1 | 1 | 0 | 317 504 B, constant | 70 |
| htmx | 19 | 9 | 2 | 0 | 3 | 705 to 714 KB (moves by 8 KB, inside the slack) | 52 |
| Tasmota | 7 | 2 | 1 | 0 | 0 | 288 920 B, constant | 87 |
| ESPHome v1 | 36 | 5 | 0 | 1 | 0 | 290 784 B, constant, until period 6 | 632 per hour of log, to 2 855 |

- **ESPHome v1 did not run a day (`js-defect-esphome-log-stop`, fixed in section 16; this paragraph is the defect as found):** the soak test pins the current outcome and names the defect. `www.js` appends each log line with `log.innerHTML += ...` and never trims the log. With the replayer's one pulse a minute (three log spans and a plain line) the log grows 522 nodes an hour, and every event serialises and parses all of it again, so an event costs time proportional to the log: 0.3 s at 1 000 nodes in a debug build, about 14 ms at 2 700 nodes in a release build (the slowest minute, which holds one pulse, is 41 ms), so about the 200 ms callback budget at the 10 to 20 times of the P4. In period 6, at 2 855 nodes, the handler's write is refused (`RangeError: page heap exhausted`, the first ones are the design's "the newest lines fall off the end"), then a wrapper cannot be made (`InternalError: out of memory`), and the stop policy sees the JS heap above 75 % of the little room that is left: *scripts stopped (out of memory, 283 KB in use); the page stays static*. After that the page shows its last states and log and no longer follows the device. Nothing leaks and nothing aborts; the counts of everything else were flat until then. Section 9 expected the log to stop at a cut and the page to go on working: that does not hold. What was observed is the refusal at 2 855 nodes, then the failures that followed it; why the room ran out there was not traced (`innerHTML +=` charges the old children it detaches beside the worst case of the new parse, which is a candidate), and a wrapper that cannot be made turns a refused write into an out-of-memory error, which the stop policy counts.
  - *Not changed here:* the fix is on the page's side (ESPHome's script is not ours) or a policy (trim a `<pre>` appended to by `innerHTML +=`, or stop only the handler). Owner's call; see open.

**Heap-cap rows (`tools/measure/src/heap_script.rs`, wasm32-wasip1 as in CI):**

| row | engine heap MB (cap 12; S3 cap 4) | device total MB (cap 18) | outcome |
|---|---|---|---|
| script-fill (Rust filler, through the meter) | 9.87 | 11.06 | the section is cut, 54 fills refused (as before) |
| script-fill, QuickJS (strings until out of memory) | 9.49 | 10.67 | out of memory caught by the script, the section is cut (as before) |
| script-fill, QuickJS, **S3 config** | 2.52 | 3.25 | the same on the S3: 1.88 MB of script before the reveal |
| **node flood**, QuickJS (detached nodes until a `RangeError`) | 10.82 | 12.00 | refused at 2.23 MB of script, the section is cut |
| node flood, QuickJS, **S3 config** | 2.40 | 3.13 | refused at 0.63 MB |
| **htmx**, 10 s of polling and its three buttons, then a navigation to the 1.8 MB text page | 8.51 (the navigation) | 9.70 | the scripts end with the document: 0 JS bytes left, `is_running` false |
| htmx on the **S3 config** | 2.52 | 3.26 | the same |

- **htmx's JS heap on the S3 is 769 KB at its peak (597 KB live at the end), against the S3's `js_heap` of 1 MB and the limit of 1 968 KB that the shared budget leaves the scripts there** (the page is tiny; the limit is the room, not `js_heap`, once the scripts run, section 4). The scripts keep running through the run, and the navigation to the heavy page peaks at 2.52 MB of the S3's 4. The native x86_64 run of the same row peaks at 897 to 918 KB (M0: 64-bit heaps are 1.15 to 1.3 times larger).
- **The node flood is the tightest row of the gate: 10.82 MB of 12** (1.18 MB under; it is one shape of flood, a detached `div` and its text per step, kept in an array). It ends at a `RangeError` with the budget, and the engine heap passes through the slab's doubling (Blitz's node vector grows to 6.5 MB at the 16 385th slot, with the old 3.3 MB live beside it). On a 64-bit host the same flood aborts at 12 MB (an allocation in Blitz's slab fails); the gate's 32-bit layout is the device's. Nothing in the facade bounds the flood by slot count; the budget does it by bytes, and the doubling is the margin's.
- The rows `reveal-then-cut` and `out of memory` are the two QuickJS `script-fill` rows, which chunk 4 had; they now also run on the S3 config. The heavy page of the navigation row is the generated text page of `heap-cap` (`heap-cap-truncated`, 1.8 MB, cut to the S3's document cap there).
- The corpus items at the end of their run are the htmx row; the other three (dashboard, Tasmota, ESPHome) are in the soak's counts instead (their heaps are 0.29 to 0.32 MB, section 15, soak).

**Heap-cap rows (`tools/measure/src/heap_script.rs`):** TBD

**S3 flash (production `js` image, `espflash save-image`, CI of PR 71):**

| image | bytes | delta | left under 8 MiB |
|---|---|---|---|
| main 61904e7 (the merge base), `js` | 8 235 728 | | 152 880 |
| this chunk on it (CI of the first push; the form trap's reordering later added 528 B) | 8 267 632 | +31 904 | 120 976 |
| main 10cc6a4 (the e-paper pixel formats merged), `js` | 8 239 168 | | 149 440 |
| this chunk merged with it (CI of the merge, before the next row's main) | 8 268 160 | +28 992 | 120 448 |
| main 276f33b (B1a: the JPEG decoder in the core), `js` | 8 191 792 | | 196 816 |
| this chunk merged with it (CI of the final commit) | 8 218 976 | **+27 184** | **169 632** |

- The non-JS S3 image is unchanged (7 480 576 B against 7 480 800 B). The P4 `js` image is unchanged (7 357 280 B, as on main): the board's `js` feature does not wire the host yet (chunk 7).
- Section 14 refitted the rest of J2 at 23-86 KB, P3 at 10-20 KB; P3 here is 27.2 KB over main (32.4 KB over the merge base, which main's own changes since then have moved: e-paper +3.4 KB, B1a -47.4 KB). The 64 KB margin is kept with 105.6 KB over it, which is what the WebSocket client of chunk 7 (10-60 KB) and the bytecode cache (3-6 KB) have left: both WebSocket choices fit.
- *Levers if needed* (none taken): `Symbol.toStringTag` on all interfaces (about 40 properties made per page, little code), the `XPathEvaluator` and `document.evaluate` rows, the in-memory storage fallback (`Memory`, which a board with a store does not use), and the select and option rows.

**Calls made here (deviations):**
1. **`location.reload()` and `history.back()` go through the engine's link path:** a reload adds a history entry.
2. **Counts, not times:** the corpus compares the first-seen order of requests and checks ranges for the polls, not M0's exact counts, which depended on its own timeline.
3. **The storage key is the whole origin escaped,** not a hash: no collisions between origins, at the price of keys up to a host name's length (a store's names are short ASCII).
4. **`Storage` has no named properties** (`localStorage.theme = 'x'` sets a plain expando that is not stored) and no global. The corpus uses the methods.
5. **A write that the budget refuses reads as the web API's own errors:** `RangeError` from the facade, `QuotaExceededError` from storage.
6. **The corpus tests are not the M0 harness:** they check the first-seen order and a range for the polls, the DOM and "no errors", and the replayer answers a pattern by substring after the page's URL resolution.

**Open:**
- ~~**ESPHome v1 stops itself**~~ (above): fixed in section 16; its log stops at the budget and the page keeps working.
- **Tasmota's and ESPHome's scripts are fetched in CI** from their pinned sources (`tools/js-spike/fetch_corpus.py`, checked by SHA-256); a failed download skips their tests with a message.
- `popstate`, `history.forward`, `innerWidth` and `innerHeight`, `Storage`'s named properties, `scrollIntoView` and `click()` are not built; each is a row and a few lines when a page needs it.
- `eng-select-and-range-inputs` is still what lets a finger change ESPHome's select and Tasmota's slider; here a value is set by script and `change` dispatched.

## 16. Memory fixes after the soak (`js-defect-esphome-log-stop`, `js-defect-node-flood-slab`, 2026-12-02)

**Why ESPHome stopped (measured).** A page with ESPHome's handler and no ESPHome (`a_log_appended_with_inner_html_stops_growing_and_the_page_keeps_running`), default config: at the first refusal (2 681 nodes) the last cut check had the page at 3.70 MB layout + 0.54 MB slab of a 9.16 MB budget, less than half. The refused check summed 1.13 MB of old children (detached, still in the ledger as laid out), 3.35 MB of `fresh` charge, the 1.50 MB pre-parse bound and 0.34 MB of JS against 5.23 MB of room. Two accounting faults:
- **`fresh` never shrank between cut checks.** One pulse is four `+=` in one tick, each re-parsing the whole log: every copy was added to `fresh`, and the copies freed again were never taken off.
- **A refused write was not charge-neutral.** Putting the old children back went through `moved` and added them to `fresh` once more (3.35 MB to 4.46 MB on the GC retry), so the JS limit fell to 0, the next wrapper was out of memory, and the 75 % rule stopped the page.

The slab was not leaking: twice the live slots is the old and the new log alive during one parse.

**Fixes (core, `dom.rs`, `cost.rs`, `engine/`):**
- **Settling:** when a write does not fit, or the JS limit falls under the scripts' claim, the facade recounts from the tree (`DomFacade::settle`): the detached roots and written bytes as the cut check does, and the page's layout and slab terms by `cost::settled_cost`, which counts elements not yet styled (inserted since the last style pass) at the fresh charge instead of as hidden. A recount only ever lowers the total, and runs only after a change. The ledger takes the recount after the host call.
- **Refused writes change nothing:** `innerHTML` checks the new content's bound beside the old children (alive and laid out until the parse is done) before it detaches them, and restores the counters if the parse fails later. So a full log that keeps trying costs no restyle per try.
- **The scripts' claim:** DOM writes, later cuts and resource deliveries leave the scripts their live bytes plus `js_slack` (an eighth of the heap, 64 KB to 1 MB, above the GC pacer's margin) plus two copies of the longest string that crossed the facade on the page (`innerHTML +=` holds the old and the new string before its write is checked). The JS limit stays `room - charge`.
- **The stop rule** matches: out of memory stops the scripts when the heap, after a collection, cannot take `js_slack` more. The page side always leaves that, so only the scripts' own bytes get there.
- **Interrupts** count within a minute of engine clock: three in a minute stop the page, also with healthy entries between them (`three_interrupts_within_a_minute_stop_the_scripts_between_healthy_entries`); ten a few minutes apart do not (`interrupts_far_apart_do_not_stop_the_scripts`).
- **Slots (`js-defect-node-flood-slab`):** facade creates (elements, text, comments, clones, parses by their bound) take free slots first. Past them they stop at `Limits::dom_nodes` slots (`facade_creates_stop_at_dom_nodes_slots`). A create that would grow the slab's buffer (a power of two of slots, `cost::slab_capacity`) needs room for the new buffer, which is allocated while the old one is alive. On the small test page a flood stops at 2 048 slots, where the doubling to 4 096 does not fit (`detached_nodes_are_charged_until_the_page_heap_is_exhausted`). Template content made by a deep clone is not pre-checked for slots.
- **Script-made text nodes** carry an inline element's weight (1 610 B) while connected (`cost::script_text_unit`), counted with their written bytes, and appending one is room-checked. Text of only whitespace, or none, carries the whitespace node's weight (280 B) instead, and the weight follows `set_text` (docs/js/budget-gap.md: such nodes hold 0.35 to 0.47 KB on wasm32, and UI libraries keep thousands of empty ones as anchors). The layout bound gives text nodes no weight, which holds for parsed pages (adjacent text is one node), but a script can append thousands of tiny ones to one element. The first CI run of the new attached flood aborted the P4 row (an allocation of 2.5 MB failed under the 12 MB cap); on x86_64 it peaked at 17.6 MB engine for 10 355 nodes, and 4.7 MB for 4 148 nodes with the weight.
- **A cut gives back what scripts wrote on the nodes it drops:** the cut check recounts the charge after it trims. Before, the ledger kept the dropped nodes' charge, and the JS limit could sit under what JS held until the next cut check.

**Tests that failed before:** `a_log_grown_by_inner_html_in_one_call_is_charged_as_written_at_once` (300 `+=` in one call: 245 refused before, 0 after; the charge equals one write of the same log, and the ledger is within the re-parses' emptied slots of it), `a_refused_inner_html_write_leaves_the_charge_as_it_was`, and the JS page above (before: refused, out of memory, *scripts stopped (out of memory, 263 KB in use)*).

**ESPHome's day (release, `EB_SOAK=day`, 24 periods):** the scripts run all day. The log grows 522 nodes an hour to 3 569 nodes in hour 7, then its writes are refused (`RangeError: page heap exhausted`, uncaught in `www.js`'s handler) and it stays at 3 569 nodes for the rest of the day. The state rows keep following the device. Wrappers, listeners, streams and the JS heap (290 800 B) are flat all day. The slowest minute is 326 ms of host time while the log grows (hour 6, about 3 200 nodes, one pulse plus the relayout of the log), and 15 to 45 ms once it is full.

**Costs:**
- A page whose scripts hold most of the room loses that slack of laid-out content at its next cut.
- A page that once moved a long string through the facade keeps two of them as slack for its life (at most `2 × script_bytes`).
- The log stops earlier than the budget alone would let it (the bound is checked beside the laid-out old log).

**Open:**
- **P4 time: ESPHome is likely still stopped on the P4, by interrupts.** Section 15 measured 14 ms per log event at 2 700 nodes in release on the host; at 10 to 20 times that is 140 to 280 ms, and the log now grows to 3 569 nodes. One pulse is four log events, so once one event passes the 200 ms callback budget, three do within a minute and the windowed rule stops the page. Once the log is full, an event only serialises the log before its write is refused: the slowest minute is 15 to 45 ms of host time for a pulse, about 40 to 220 ms an event at 10 to 20 times, so the full log is borderline too. To be measured in QEMU with the corpus (chunk 7). Remedies: a lower log bound for the P4, or a callback budget that grows with what the page writes.
- **Heap-cap rows** (wasm32, CI of the merge with main bf76cd7):

  | row | engine MB (cap 12; S3 4) | device total MB (cap 18) | outcome |
  |---|---|---|---|
  | node flood | 8.55 (10.82 before) | 9.73 | refused at 1.97 MB of script, the section is cut |
  | node flood, S3 | 2.40 (2.40) | 3.13 | refused at 0.61 MB |
  | attached flood (new) | 3.36 | 4.55 | refused at 1.26 MB of script, cut |
  | attached flood, S3 (new) | 1.67 | 2.50 | refused at 0.38 MB, cut |

  The script-fill and htmx rows are as before (9.47, 9.33, 2.39; 8.51, 2.52).
- **S3 flash** (CI of the same merge): the production `js` image is 8 231 136 B against main bf76cd7's 8 228 112 B (+3 024 B, 157 472 B left under 8 MiB); the non-JS image is +736 B. The P4 speed gate passes.

## 17. Network safety as built (`net-safety`, 2026-12-02)

A review found that a public page could reach private home-network addresses without a script (`<img src="http://192.168.1.50/cm?cmnd=Power%20Toggle">`) and with one (`location.href`, script `src`), and `file:` URLs too. The rules, in the core so every adapter gets them (docs/api.md, Network safety):
- **Initiator:** every request a document makes carries `Request::initiator` (its URL): subresources (`forward_requests`, so also what `innerHTML` and `createElement` add), `src` scripts (`collect_scripts`), the host's requests and streams (`HostIo::prepare`) and its navigations (`Nav::Load`). User taps and submits carry none.
- **Private Network Access:** a public initiator sets `Request::block_private`; `wire.rs` refuses a private target on every hop, the cache does not answer it from the store, and adapters check the resolved address (SimNet and EspNet do; EspNet cannot pin the connection to the checked address, see docs/api.md). The host's same-origin rule already keeps scripts on their own host; the flag on their requests is what lets the adapter stop DNS rebinding.
- **`file:`** only from `file:` pages. **`SameSite`** `Lax` and `Strict` stay off cross-site requests by a page.
- **Bounds:** 16 host requests in flight, 8 streams, 64 KB request bodies; header names and values checked (forbidden list per the Fetch spec plus `User-Agent`, `Proxy-*`, `Sec-*`).
- **Split DNS** is the known gap: a page on a public name that resolves to the LAN is treated as public, so an adapter's address check refuses its own requests. Fix later by having the adapter report a document's address.

## 18. Web components as built (`js-ce`, 2026-12-03)

General web features for pages built from web components (Lit and the like; Home Assistant's frontend is the hardest case, docs/js/ha-real-design.md on its branch). Everything is in the J2 host, as table rows (section 12's pattern), behind three cargo features of `embedded-browser-js`, all off by default and off on the S3: `js-custom-elements`, `js-dom-traversal` and `js-shadow-shim` (`js-web-components` turns on all three). Without them every hook is an empty inline function and the row lists are empty. The core and the `Dom` facade are unchanged.

**Where:** `host/wc.rs` (the hooks the DOM bodies call, the features' row lists), `host/custom.rs`, `host/traversal.rs`, `host/shadow.rs` with the CSS rewrite in `host/scope.rs`; tests in `host/tests/wc.rs`.

**Custom elements (`js-custom-elements`):**
- `customElements.define`, `get`, `getName`, `whenDefined`, `upgrade`; `CustomElementRegistry`. Names are checked (a hyphen, lower case, not reserved); a second definition of a name or a constructor, a non-constructor and `extends` (customized built-ins, `is=`) are refused. `define` reads the page's getters (`prototype`, the callbacks, `observedAttributes`, `disabledFeatures`) before it repeats the checks and registers the definition, so a getter that defines the same name makes the outer call fail. A frozen constructor works (its definition is then found by a scan). At most 1 024 definitions per page.
- **`HTMLElement` is constructible through `super()`:** for `new X()` and `createElement` of a defined name it makes the element; during an upgrade it returns the element being upgraded (the definition's construction stack) with `X.prototype`.
- **Upgrades:** `define` upgrades the document's elements of its name in tree order; an insertion into the document upgrades what it brings in (`appendChild`, `innerHTML` on a connected element, `insertAdjacentHTML`, ...); `cloneNode` and `importNode` upgrade the clone at once; a template's content, its clones and `DOMParser` results are inert (not upgraded until inserted). A wrapper is made only for an element whose name is defined: the walk over a new subtree reads tags through the facade, since wrappers are lazy.
- **Reactions** (`[CEReactions]`): tree and attribute changes queue them; the table's trampolines run what a bound call queued before it returns to JS (one choke point, `wc::mark` and `wc::reactions`). Order per element: constructor, `attributeChangedCallback` for each observed attribute present, `connectedCallback`; a move is `disconnectedCallback` then `connectedCallback`. The elements leaving the document are collected (as wrappers) before the change, so one that nothing else reaches still gets its callback. A throwing constructor or callback is reported (`js: uncaught ...`) and the call that queued it goes on. A failed upgrade marks the element failed: it gets no callbacks and is not upgraded again (if the constructor threw after `super()`, the element keeps the class's prototype). Once a reaction fails past the entry's deadline or out of memory, the rest of the queue is dropped.
- **Attribute changes** (only real ones: not removing an absent attribute, not a write the page budget refused) reach `attributeChangedCallback` from `setAttribute`, `removeAttribute`, `toggleAttribute`, the reflected properties (`id`, `className`, `hidden`, ...), `classList` and `dataset`. Not from `style.x = ...` (inline style is not the `style` attribute, section 14) or `select.value`.
- **`adoptedCallback`** is stored and runs from `document.adoptNode` of a node from an inert tree. There is one document per page, so nothing else adopts.
- **`ElementInternals`** (`attachInternals`, once, for a defined element, unless `disabledFeatures` has `internals`): `setFormValue` (value and state kept), `setValidity` (flags and message; a flag without a message is a TypeError), `validity`, `validationMessage`, `willValidate` (not with `disabled` or `readonly`), `checkValidity` and `reportValidity` (an `invalid` event, no UI), `form`, `labels` (empty), `shadowRoot` (closed roots too), and `states`. The form members need `static formAssociated = true` (else NotSupportedError). ARIA members are plain properties.
- **`CustomStateSet`** is a `Set` with its own prototype. **`:state()` does not match:** Stylo 0.24 parses it (`NonTSPseudoClass::CustomState`), but the fork's matcher answers `false` (`blitz-dom/src/stylo/dom.rs`), and `:defined` also answers `false`, so `:not(:defined)` matches every element. Both are fork work (below).

**Traversal (`js-dom-traversal`):** `document.createTreeWalker` and `TreeWalker` (all seven steps of the DOM algorithms, `whatToShow`, a function or `{ acceptNode }` filter; `nextNode` from a current node outside the root climbs to the top, as Lit's walker over the document needs), `NodeFilter`, `document.importNode`, `document.adoptNode`, and `getAttributeNames`, `hasAttributes`, `toggleAttribute`, `localName`, `nodeName`. A walker keeps its root and current node as wrappers, never as handles across turns.

**Templates (all builds):** `template.innerHTML = ...` now fills the template's content, as browsers do; before, it gave the template children, and `content` stayed empty. The markup is parsed in the template's context (table rows stay rows) and moved into the content. Lit builds every template this way.

**Shadow DOM shim (`js-shadow-shim`):**
- `attachShadow({ mode })` (custom element names and HTML's list of hosts; once per element) inserts an `eb-shadow-root` element with an inline `display: contents` as the host's first child and returns it with `ShadowRoot.prototype`: `host`, `mode`, `innerHTML`, `getElementById`, `adoptedStyleSheets`, `nodeType` 11, and the `Node` members. `element.shadowRoot` (open roots), `getRootNode()` stops at the root unless `{ composed: true }`.
- `CSSStyleSheet` (`replaceSync`, `replace`, `cssRules` as a static list of `{ cssText }`, `insertRule`, `deleteRule`) keeps its rules as text. `adoptedStyleSheets` on a root puts one document `<style>` per distinct scoped text into the head (so roots of one tag share it, also when a component makes a sheet per instance), the rules rewritten (`scope.rs`): `:host` and `:host(X)` become the host's tag, `:host-context(X)` becomes `X tag`, `::slotted(X)` becomes `tag > X`, `::part(p)` becomes `> eb-shadow-root [part~="p"]`, and any other selector is prefixed with `tag > eb-shadow-root `. A style leaves the head when no root's sheets scope to its text any more, and `replaceSync` moves a sheet's uses to the style of its new text. Bounds: at most 256 shim styles (further distinct texts are not applied, logged once), 256 KB of text per sheet (`RangeError` past it), and at-rule blocks rewritten 8 deep (rules nested deeper are dropped). `document.adoptedStyleSheets` adds unscoped styles the same way. Lit's feature test passes (`ShadowRoot`, `adoptedStyleSheets` on `Document.prototype`, `replace` on `CSSStyleSheet.prototype`), so Lit shares one sheet per component instead of a `<style>` per instance.
- **The seam the engine replaces** (ADR 0020; done with `js-shadow-dom`, section 22): `shadow::attach_shadow`, `shadow_root` and `shadow_host` are the three facade calls ha-real-design.md section 2.3 plans, and `shadow::adopt` is the per-root sheet hand-over. When the fork has Shadow DOM, these four call the facade and the container, the rewrite and the clone strip go; the rows above them stay.

**The shim's limits** (what the engine version fixes; with `js-shadow-dom` every one of them but the sheet details is fixed, section 22):
- **The light DOM sees the container.** `host.childNodes`, `children`, `firstChild`, `innerHTML`, `textContent` and `querySelector` from outside include the shadow tree; setting the host's `innerHTML` or `textContent` removes it. `root.parentNode` is the host, and `closest()` from inside crosses into the host's tree.
- **Slots are not distributed.** The host's light children stay where they are and render after the shadow content (the container is the first child); `<slot>` shows its fallback content. `assignedNodes`, `assignedElements` and `slotchange` are not built.
- **Scoping is by host tag, not by root:** a component's rules also match inside nested shadow trees of the same component and below them; a `<style>` element inside a shadow tree is global and unscoped; `:host` in a sheet adopted by the document stays as written.
- **Events** are not retargeted and have no `composedPath`; `event.target` is the inner node.
- **Clones** of a host leave the container out (a clone has no shadow root). Copies made by any other path (`outerHTML` read and parsed again) carry an `eb-shadow-root` element that is not a root.
- **Styles are released by adoption, not by the host's life:** a removed or collected host whose root still adopts a sheet keeps its style in the head (bounded by the 256 styles, which are shared by text).
- **The styles are visible:** the `<style>` elements the shim adds are in `document.head`, so `querySelectorAll('style')` and `document.head.children` see them.
- **Sheets:** `adoptedStyleSheets` reads a copy (`push` on it changes nothing); `media`, `disabled` and `@import` are ignored; a rule's text is not checked until the document parses it.
- **`:state()` and `:defined`** do not match (above).

**Blitz fork needs** (a patch on `lhns/blitz` goes with an ADR 0009 amendment and the same pin in the three manifests; not done here):
- `:state()`: per-element custom states in blitz-dom (on `ElementData`), `match_non_ts_pseudo_class` answering `CustomState` from them, a restyle of the element and its subtree when they change, and a facade call (`Dom::set_custom_state`) that `CustomStateSet.add`, `delete` and `clear` call. Small, but it changes the facade, which the S3 links whole (section 12), so it belongs with the engine's Shadow DOM (ADR 0020).
- `:defined`: true for every element that is not a custom element name, and for upgraded custom elements. Needs a per-element flag the host sets at upgrade, through the same facade call.

**Tests** (`host/tests/wc.rs`, run with `--all-features` in CI): lifecycle order of an upgrade on `define`, attribute reactions (observed only, removal, `toggleAttribute`), removal and moves; `createElement`, `new` and `whenDefined`; the refusals of `define`; upgrades on insertion but not in detached trees; clones upgrade, template content and its clones stay inert; a throwing constructor and a throwing callback; internals, validity, `invalid` events and states; the tree walker's seven steps with skip and reject filters; a walker over the document walking an imported fragment; the element members; the shadow root's members, refusals and clone strip; one style per sheet and tag across five instances, applied (layout sizes), rewritten by `replaceSync` and removed when unused; and a small Lit-style library written for the test (reactive properties from attributes, batched microtask updates, cached templates with comment and attribute markers found by one walker over the document, `importNode`d instances, a shadow root with an adopted sheet, `?attr` and `@event` parts), whose component renders, counts a real tap and re-renders its child; `template.innerHTML` with table rows; `adoptedCallback` from `adoptNode` out of a template's content. `scope.rs` has unit tests for the rewrite. Real Lit has not run on the host yet (open).

**S3 flash** (production `js` image, `espflash save-image`, CI):

| image | bytes | delta | left under 8 MiB |
|---|---|---|---|
| main 3a92b3f (the merge base), `js` | 8 248 368 | | 140 240 |
| this PR with `js-web-components` on (measurement commit, reverted; before the last fixes) | 8 356 768 | **+108 400** | 31 840 |
| this PR (9cc2dce, on main 1f9adad, which is the same size as 3a92b3f), features off | 8 249 264 | +896 | 139 344 |

- **With the features on, the S3 would fall under the 64 KB margin** (31.8 KB left), so they stay off there, as planned (the HA profile is P4-only). The cost is about 108 KB for about 70 rows and the reaction, upgrade, walker, sheet and rewrite machinery, the same order as chunk 4's DOM core (section 14).
- The default build grows by 896 B: the template fixes (`innerHTML` into and out of the content) and the hooks' call sites. The non-JS S3 image is unchanged (7 457 648 B on both). The stack probe page used 469 of 768 KB with the features on (468 KB before).

**Open:**
- `:state()` and `:defined` (fork, above); slots, retargeting and real scoping (the engine's Shadow DOM, ADR 0020).
- Form participation of form-associated elements (`FormData` from a form, `formResetCallback`, `formDisabledCallback`); `MutationObserver` is real (`host/mutation.rs`).
- `Event.composedPath` and `HTMLSlotElement` members, which HA uses; scoped registries (HA ships a polyfill that runs on top).
- ~~A smoke run of the real Lit (and of HA's bundle) on the host~~: done in [ha-stock-real-host.md](ha-stock-real-host.md) (2026-12-03). HA's stock frontend renders through the shim; the members it was missing are bound there.

## 19. ES modules and inserted scripts as built (`js-modules`, 2026-12-03)

A general browser feature, for every site: `<script type="module">`, static `import` and `export ... from`, dynamic `import()`, `import.meta.url`, and `<script>` elements that JS creates and inserts (classic and module). Behind the cargo feature `js-modules` (core and `embedded-browser-js`; boards `js-modules`), off by default and on the S3. Without it everything is as before: module scripts are skipped, `nomodule` ones run, inserted scripts never run.

**API (all additive, defaulted):**
- `ScriptHost::modules() -> bool` (default `false`; `QuickJsHost` says yes with the feature). Then the core collects module scripts too (`PageScript::module`, `src` the URL after redirects), skips `nomodule` classic ones, and counts module scripts in the first cut's "a script was dropped" rule and in the reservation.
- `HostNet::fetch_script(url) -> Result<ReqId, NetError>` (default `Unsupported`): code by the `src` rule, below.
- `Dom::inserted_scripts() -> Vec<NodeHandle>` (default empty): script elements JS created with `createElement` that became ready to run (connected with a `src` or text: on insert, on `src` set, on text put in), each once, also if removed since.
- `QuickJsHost::compile_time()`; `HTMLScriptElement` with reflected `src` and `type` (chunk loaders set them as properties). `Limits` and `HostOptions` are unchanged.

**Can `import()` settle after an async fetch? Yes, without a QuickJS fork.** QuickJS-ng's loader is synchronous, and `import()` calls it from a job, so it cannot wait. Measured in a spike (QuickJS-ng 0.16.2) and now the design:
- The normalizer resolves a specifier whose graph is not in yet to a stand-in module named `<url> pending <n>`. Its only export is `then`; it is registered under that name, never under the URL.
- `import()` resolves its promise with the stand-in's namespace, which is a thenable, so the promise adopts it (the spec's thenable resolution, the same quirk a module exporting `then` shows in browsers). The stand-in's `then` waits for `import.meta.ready`, a promise the host settles once it has fetched the graph, then imports the URL again, which the loader now serves from memory, and passes on the real namespace.
- Two `import()`s of one pending URL share the stand-in; a graph that failed is fetched again by the next `import()` (`<n>` moves on), so a flaky network does not stick.

**Loading (on `Net` and `tick`, ADR 0003; `host/modules.rs`):**
1. **Fetch the static graph first.** QuickJS resolves a module's static imports while it compiles it, even compile-only. So a module is compiled only once its whole static graph is in memory. `scan.rs` (a lexer: comments, strings, templates, regular expressions by the usual heuristic) finds the specifiers of `import ... from`, `import "x"` and `export ... from` in each fetched text; each is resolved (absolute, or `/`, `./`, `../`; a bare specifier fails, there are no import maps) and fetched. At most 6 script fetches in flight, the rest queued; they share the core's 16 host requests and wait when those are taken.
2. **Compile in tick-sized steps.** A fetched module whose imports are all compiled compiles in an entry of its own, as many per tick as the tick's JS budget allows (at least one), so a large graph does not stall flings for its whole compile. Only a cycle's members compile inside their root's compile (`nested`, a test counter). While anything is ready in memory (a module to compile, a script to run, an `import()` to settle), `next_wake` asks for the next tick at once, so a board loop that sleeps does not stall a load.
3. **Run.** The root runs through `JS_LoadModule`, as `import()` does; its evaluation promise is polled, and a rejection is logged like an uncaught error (and counted for the out-of-memory rule).
4. **Order:** the page's scripts run as HTML orders them, all after the parse as before: first the classic scripts in tree order, then the deferred ones in tree order (modules, and classic `src` scripts with `defer`); a module waits for its graph, and the scripts after it wait for it. (Decided 2026-12-09, follows the HTML spec: until the failure census, docs/js/web-apis.md, modules ran in tree order among the classic scripts, so a VitePress bundle in the head ran before the inline script at the end of the body that sets its data. `async` wins over `defer`, with and without `js-modules`.) `DOMContentLoaded` fires after the last; the core's `load` is held until then. Top-level `await` does not hold the scripts after it. Inserted scripts run as their code comes in (async), and `src` ones get `load` or `error` (module ones after evaluation).
5. **The loader never fails.** A module it cannot give (a fetch that failed, a syntax error, a specifier the scan missed) is a uniquely named module that throws a `TypeError`, so the import fails at link or evaluation. QuickJS marks a module resolved before its imports are, and frees a module whose compile failed while a cycle partner may already point at it: a failed resolve could leave dangling links (test `a_cycle_with_a_broken_member_fails_every_import_of_it_and_nothing_dangles`). Only out of memory can still fail the loader; then the page's scripts stop.

**Network rule: the `src` rule.** A module, an import and an inserted script are code the page runs, as a classic `src` is (section 2, step 4): any origin, `Request::from_page` (Private Network Access, `file:` only from `file:`), through the cache, at most `script_bytes` (the core also fails a longer body). No CORS, as everywhere in J2. Because that lets a page run another origin's response, two things keep it from reading one: a module's compile error from another origin reaches JS only as "the module failed to compile" (QuickJS's messages quote the source; the full text goes to the board log), and a module whose response has a `content-type` that is not JavaScript fails (JSON and HTML are not run; classic code is not checked, as a page's `src` script is not). Import attributes (`with { type: "json" }`) are refused: JavaScript modules only.

**Memory:** fetched module texts are counted on the JS meter until they are compiled, then dropped (their bytecode is in the JS heap, counted there); inserted scripts' texts the same until they run. Page module sources also count against the `js_heap` cap on sources (as classic ones). Caps per page: 512 modules, 256 stand-ins, 64 inserted scripts waiting. Navigation drops the map with the context and cancels the fetches (the core's `clear_host`); the stop policy cancels them too.

**Errors:** a failed static import keeps its module from running and logs (`js: module URL failed: HTTP 404`); a failed `import()` rejects with a `TypeError` (`SyntaxError` text inside for a same-origin syntax error); a bare specifier, import attributes, a non-JavaScript answer or one over `script_bytes` fail the same way. The page goes on.

**Compile time and the budgets.** Before, the 2 s per script and 200 ms per callback included compiling, since the deadline is armed before `JS_Eval`. QuickJS's parser never polls the interrupt handler (spike: 0 polls while compiling 1.96 MB, 162 ms in a host debug build), so compile time could not be stopped, yet it used up the deadline: a large script that ran briefly could be interrupted. Now every compile (classic scripts too, with or without the feature) is timed, and the entry's deadline moves by that much: the per-script and per-callback budgets count running only (test `compile_time_does_not_count_against_the_script_budget`). The worst stall from compiling is bounded by `script_bytes` per script (about 1-2 s for 512 KB on the P4 at section 7's 838 instructions per byte), not by a time limit. The 5 s load budget still counts compiling.

**Proposed (not built): per-board time limits.** `HostOptions` already carries the budgets, and boards build it, but its defaults are the design's for small pages. A page like Home Assistant's frontend compiles 5 MB (10-21 s on the P4) and runs its top levels for 9-28 s more (docs/js/home-assistant-real.md, Time), far past 5 s. Proposal: boards set `load_ms` and `script_ms` per board (or per origin with J4); defaults unchanged. Raising them lets a runaway page hold the panel longer before it is stopped: up to `load_ms` of JS while loading, in entries of at most `script_ms` (interrupts still count, three in a minute stop the page), during which a tick's frames wait.

**Tests:** `host/module_tests.rs` (tree order with classic scripts, `nomodule`, `DOMContentLoaded` and `load`; a module-only page; a cycle with live bindings; `import()` waiting for its graph, two at once, the same namespace again without a fetch, relative to a module; `import.meta.url` of an inline module and after a redirect; failures: 404, network error, syntax error, a failed import of a module, bare specifiers, import attributes, HTML instead of JS, a retry after a failure, the page going on; another origin's module and its hidden error; inserted scripts: `src` before and after insertion, text, module, `load` and `error`, `innerHTML` scripts never, removed after insertion still runs; over `script_bytes`; navigation mid-graph; a cycle with a broken member; 25 modules while the page holds 14 of the 16 requests; the stop policy mid-graph cancelling its fetches; the meter back at zero after a page left with modules waiting; `next_wake` while work is ready; with `js-custom-elements` too, an inserted module that defines an element the page has upgrades it in tree order, constructor, observed attributes, then `connectedCallback`, before its next statement, and an element inserted after the script upgrades on insertion), `host/modules/scan.rs` (the scanner), `host/compile_tests.rs`, and the core's `script_tests.rs` (`modules`: collection, the cut rule, inserted-script detection, `fetch_script`'s rule). CI runs the js crate with all features and the core with `js-modules`; the corpus and soak run with it off (workspace) and on (`--all-features`).

**Fixed after review** (each with a test that failed before):
- **The fetch queue waits on `HostNet::can_fetch`** (new, defaulted), not on an error's text: an `import()` whose URL held "in flight" stalled every later fetch. Specifiers resolve to `http`, `https` and `file` only (`data:` and the like fail at once).
- **The scan is linear and bounded:** at most 512 imports per module and 2 KB per specifier, else the module fails; the imports kept are counted on the meter with the text.
- **Another origin's failures are generic** ("a module failed to load"): its status codes, content types, bare specifiers and the URLs it imports never reach page JS (the board log has them).
- **Compiling after load has an allowance:** compile time does not count against an entry's budget, so after `load` the host sums it over a minute and stops the page past `load_ms` (a timer inserting a large script each time compiled forever). A cycle member's compile is no longer counted twice. A page may insert at most 1 024 scripts in its life.
- **An inserted script is held by its wrapper until it ran,** so its node cannot be released and its slot reused before `load` or `error`. (Listeners a page put on a wrapper it then dropped before the entry ended are lost with the wrapper, J2's model of section 3.)
- **Only live stand-ins count** against 256, so a long-lived page does not run out; stand-ins and failing modules are named from side tables, so a specifier cannot forge either.
- **Text put into a connected script** (`textContent`, or its text child's) makes it ready, as documented.
- `closure` uses a set, and `next_wake` checks waiting `import()`s only after something arrived.

**S3 flash** (production `js` image, `espflash save-image`, CI of PR 94; the feature was turned on for the S3 image in one measurement commit, then reverted; that run also passed the S3 QEMU stack probe and dashboard golden with modules on):

| image | bytes | delta | left under 8 MiB |
|---|---|---|---|
| main 3a92b3f, `js` | 8 248 368 | | 140 240 |
| this branch, `js` (feature off, as shipped on the S3) | 8 250 688 | +2 320 | 137 920 |
| this branch, `js` + `js-modules` | 8 281 088 | **+30 400** over off | 107 520 |

The feature-off cost is the compile split and the defaulted seams (the non-JS image is +1 760 B for the core's seams). With the feature the S3 would keep the 64 KB margin (43.5 KB over it), but it stays off there: no board needs it yet, and the P4 has room. No CI job builds a device image with the feature on.

**Not built (each general, none needed by the tests):** import maps and bare specifiers, JSON and CSS modules, `import.meta.resolve`, `document.currentScript`, `<link rel=modulepreload>`, workers; inserted inline scripts run after the inserting task, not inside `appendChild`; `async = false` ordering of inserted scripts; `load` on the page's own `src` scripts. The scanner is a heuristic: a specifier it misses fails that import (counted, 0 in the tests).

## 20. Board-settable limits and the large-sites preset (`board-limits`, 2026-12-03)

- **Settable per board:** `HostOptions` has the page load (`load_ms`, 5 s), script (`script_ms`, 2 s) and callback (`callback_ms`, 200 ms) budgets, the JS stack limit (`stack`, 256 KB) and the interrupt rule (`interrupts` 3 within `interrupt_window_ms` 60 s). The per-tick JS budget is the core's `Limits::js_tick_ms` (30 ms). The defaults are unchanged.
- **`HostOptions::large_sites`:** load 180 s, script 30 s, callback 2 s, JS stack 512 KB (Home Assistant's frontend needed it on the host, `docs/js/ha-stock-real-host.md`); tick unchanged. Boards opt in: `p4-function-ev-real` with its `large-sites` feature (off by default), the S3 not at all. **A runaway page can then hang the panel that long**: a script loop is interrupted only after 30 s, and the page is stopped at the third.
- **`ENGINE_STACK` = `engine_stack(js_stack)`** = JS stack limit + 512 KB. The 512 KB is what the engine needs besides the JS limit: native code that JS calls at its limit and that recurses with the tree (456 and 468 KB measured with the 256 KB limit, so about 200-212 KB; about 264 KB at the parse's 256-level bound) plus margin, as before. 768 KB for the default (S3 unchanged), 1 MB for the preset (PSRAM, `spawn_psram`). Derived from the section 12 measurements, not re-measured: the preset's 1 MB is for H1 to confirm with the stack probe at the 512 KB limit.
- **Refused DOM writes** (page heap, node slots, parse bounds, string length) log one warning per kind per page with the sizes, through the board's logger. They were silent before.

## 21. Compiled scripts in the store as built (`js-store`, 2026-12-03)

Owner decision (2026-12-03): any site's compiled scripts may be kept on SD or flash after the first load, not only Home Assistant's; big sites may load slowly. This builds section 7's cache together with the open step of the lazy bodies (docs/js/lazy-functions.md): the lazy blob (ADR 0018) is written to the browser's `BlobStore` and the function bodies are read from there instead of RAM, and a later load reads the stored blob instead of compiling. Behind `js-lazy-functions` (the cache needs its split bytecode); it acts only with a store and `Config::store_secret`. Code: `crates/embedded-browser-js/src/code_cache.rs`, `Lazy::compile_cached` in `lazy.rs`, `compile_page` in `host.rs`; the fork changes are in ADR 0009's amendment of 2026-12-03 (second).

**Flow** (every classic script and module the host compiles, sources of 2 KiB or more):
- **Key** `jsbc.<32 hex>`: SipHash-2-4-128 under k1 (the secret's first half) of the build id, the format, the lazy options (sources kept, line tables kept), script or module, the name (the URL, or `inline script n`) and the source. The source arrives through the HTTP cache first, so the store saves compiling, not fetching; a changed source never finds an old entry.
- **Miss:** the script compiles; the fork's compile hook hands over the lazy blob and its head length; it is written to the store (`put_parts`: header and blob, no second copy in RAM), pinned, and the script's bodies are read from that entry. A store that keeps nothing or cannot pin falls back to the blob in RAM, as without a store.
- **Hit:** the entry is pinned and its header checked; the head (the atom table and the top-level function's own body, `head_len` bytes) is read and checked, and `JS_ReadObjectLazy` builds the script or module from it, every nested function a header whose body stays in the store. A module is resolved after the read (`JS_ResolveModule`). An entry that fails a check is dropped and the script compiled.
- **Build id** (`BUILD_ID`): the crate version, the target and rquickjs-sys's `source_hash`, a hash of the QuickJS C sources and defines that our rquickjs-sys fork exports (`links = "quickjs"`). Bytecode never crosses engine builds; the build fails if the feature is on without the fork's hash.

**Integrity** (section 7's threat model: the card can be rewritten, and QuickJS does not validate bytecode):
- **Entry:** magic `EBJS`, format, chunk size, head length, blob length, the key's hash, a SipHash-2-4-64 MAC per KiB of bytecode (bound to the key and the chunk index), a SipHash-2-4-128 MAC of all that, then the bytecode. Both MACs are under k2. Another device's entries, an entry copied onto another key and a changed header all fail.
- **Every read is checked,** not only the load: the chunk MACs stay in RAM (8 B per KiB of bytecode, about 57 KB for Home Assistant's 7.3 MB), and each read checks the chunks it touches. One window of 16 checked chunks (16 KiB) per page serves neighbouring reads. A card changed while the page runs therefore cannot feed QuickJS either.
- **A failed read** (a MAC mismatch, an I/O error, a card pulled) throws `InternalError: function body unavailable` in the function that needed the body; at the end of that entry the host stops the page's scripts (`its compiled code in the store failed a check`) and removes the entry, so the next load compiles again. Recompiling mid-page is not possible: the live functions belong to the stored bytecode.
- **`from_bytecode` stays `unsafe`** and is not used; QuickJS reads stored bytes only through a `code_cache::Verified`, which only `code_cache::load` makes after the checks.

**Storage API (core):** `BlobStore` gains `pin(key) -> Option<Box<dyn PinnedBlob>>` (default `None`) and `put_parts` (default: joins the parts); `PinnedBlob` has `len` and `read_at(offset, buf)`. While a pin lives the store neither evicts nor replaces the value, and a `remove` waits for the last pin. `NoStore` and stores without pins keep the blob in RAM as before. `Config::store_secret: Option<StoreSecret>` (32 bytes, `Debug` does not print them) and `HostNet::store_secret()` (default `None`) carry the secret to the host.

**Stores:**
- **`FolderStore`** moved from the simulator into the core behind `store-folder` (std::fs only): pins are bookkeeping, and at most two files are open for the pinned values' reads (FAT's open-file limit); a value that does not fit the cap beside the pinned ones is not written; a rename onto an existing file falls back to remove and rename (FAT's rename does not replace).
- **ESP (`embedded-browser-esp`, feature `store-fat`):** `store::mount_flash_store(label, base, cap)` mounts a wear-levelled FAT partition into the VFS and returns a `FolderStore`; `store::store_secret(nvs)` makes the secret once with the hardware RNG and keeps it in NVS. The S3 board's `store-fat` feature mounts its `storage` partition (now `data, fat`, 1.9 MB) with a 1 MiB cap and sets the secret; off by default. Compile-only: no board hardware in CI. **Since 2026-12-04 (ADR 0024)** `mount_flash_store` is `mount_store`: one `TieredStore` over the SD card (the board's `eb_board_sd_mount`) and the flash partition (3.9 MiB, `fat`, run on a thread of its own because flash cannot be written from the PSRAM-stack engine thread); the real boards mount it and set the secret. See docs/plat/storage.md.

**Deadline:** a body read's time is credited per the rule in `lazy.rs` (ADR 0018): only successful reads, at most the call's budget in total. With the store the read includes the chunk checks. Reads during a compile through the store are not credited: the compile's time already moves the deadline and counts against the load budget.

**After review** (fixes on this branch, each with a test that failed before it, except the secret):
- **Modules:** reading a module resolves its imports with `JS_ResolveModuleLazy` (fork), which frees nothing: `JS_ResolveModule` freed every unresolved module on failure, among them an importer whose read was still in progress (use after free, `a_failed_resolve_inside_a_read_frees_nothing_still_held`). A module whose imports fail once others may hold it is marked failed (importing it throws), not freed.
- **No write under another key:** a module loader runs its compiles with no target set (`Lazy::nested`), as do compiles too short for the store, so an importer whose own write failed cannot have an import's bytecode kept under its key (`an_import_never_writes_under_its_importers_key`).
- **The header is read once:** every field comes from the read the MAC covers (`every_header_field_comes_from_the_checked_read`).
- **RAM:** a page that only reads from the store is charged the read window; the header and the head are charged to the meter while they are read, and sized with `try_reserve`. Failures are tracked per stored blob, not per key.
- **Secret:** the ESP's store secret is made with the RNG's ADC entropy source on (`bootloader_random_enable`), since Ethernet boards and the P4 have no radio running.
- **`FolderStore`:** eviction follows uses kept in RAM (FAT times are coarse or never set; file times only order files not used since the store was made), and removals while pinned are a set (a stale record deleted a fresh value).
- **Format:** `code_cache::FORMAT` is part of every key; bump it with any change to the entry layout.

**Measured: Home Assistant** (`tools/js-spike/examples/ha_time.rs`, the Overview page of docs/js/lazy-functions.md with its fixtures, native x86_64 release on Windows, the M0 harness; `EB_STORE=<dir>` keeps the modules in a `FolderStore` there; one run each, the store's first run on an empty folder). This frontend copy loads 128 modules; the figures are 64-bit, so they are larger than lazy-functions.md's 32-bit ones.

| | lazy, blob in RAM | store, first load (compile, write) | store, later loads (read) |
|---|---|---|---|
| heap peak | 53.07 MB | 45.62 MB | 45.05 MB |
| heap at rest | 51.27 MB | 43.82 MB | 43.24 MB |
| of which lazy bodies' RAM (blobs; MAC tables and window) | 7.53 MB | 83 KB | 67 KB |
| modules read from the store | — | 0 | 128 |
| compile | 1 032 ms | 3 142 ms | 174–337 ms |
| start-up | 3 021 ms | 6 924 ms | 1 904–2 058 ms |
| push | 24.9 ms | 26.4 ms | 18.8–25.2 ms |

- **RAM:** the store takes the blobs off the heap: −7.45 MB at rest (−14.5 %), what lazy-functions.md expected. The entries take 7.6 MB in the folder.
- **Time:** a later load reads instead of compiling (compile −67 to −83 %), start-up −32 to −37 %. The first load pays the write, its MACs and the folder store's eviction scan per entry (128 files on an NTFS disk with a virus scanner); on SD the write is the cost to measure.
- **Same page:** the DOM checks (element hashes before and after the push) and the error count match in every run.
- **Bytes read:** 3.28 MB for 3 981 bodies, now each function's own body (the layout before read nested records too: 9.1 MB for 4 534 bodies on lazy-functions.md's run).
- **Fork checks:** QuickJS-ng's `tests.conf` (0/115 errors) and the test262 fast subset with every script and module through the split writer and reader and every idle body evicted at each GC and interrupt poll (`QJS_LAZY_FORCE` + `QJS_LAZY_STRESS`): 49 errors in 51 747 runs, the same as stock QuickJS-ng in the same container (Alpine, musl). The forced run found that a module read back lost its imports' attributes (fixed in the fork).
- **Our tests:** `host/store_tests.rs` (a later load read from the store; no secret, nothing kept; bytes changed under a running page stop its scripts and the entry is compiled again; a module graph with a cycle cold, warm and with one entry missing), `code_cache.rs` (keys, ranges, changed bytes, other key or secret), `folder_store.rs` (pins).
- **Device:** not measured (no SD on the CI boards). The reads are checked 1 KiB chunks in one 16 KiB window, so a body costs one or two small reads on the card.

## 22. Shadow DOM in the engine (`js-shadow-dom`, 2026-12-03)

`js-shadow-dom` (`js-web-components` plus the core's `shadow-dom`, ADR 0020, docs/js/shadow-dom.md) puts the shim's seam on the core's facade. Off on the S3; the P4 board has it as a feature, off by default. The shim stays for builds without it (CI runs both).

**What changes against the shim:**
- **`attachShadow`** calls `Dom::attach_shadow`: the root is a real node (a fragment with no tag), not among the host's children. `host.childNodes`, `children`, `innerHTML`, `textContent` and `querySelector` no longer see it, `root.parentNode` is `null`, `getRootNode()` stops at the root and `{ composed: true }` goes on through the hosts to the document. `is_root` asks the facade. A clone has no shadow root (the core does that; the shim's `strip` is not built).
- **Wrappers:** a shadow tree belongs to its host's anchor (`node::tree_root` climbs from a root to its host; `node::local_root` is the spec's root for `getRootNode`), and `node::subtree` includes a host's root, so a wrapper in a shadow tree is moved, kept and freed with the host's tree and the sweep never sees a root alone.
- **Sheets:** a `CSSStyleSheet` holds an engine sheet (`sheet_new`). `replaceSync`, `replace`, `insertRule` and `deleteRule` keep the rule list for `cssRules` and give the engine the joined text (`sheet_replace`); `adoptedStyleSheets` on a root or the document calls `adopt_sheets`. Every root that adopts a sheet shares it, so a component with N instances costs one parsed sheet. Scoping is the engine's: a root's rules do not match outside it or in a nested root, `:host`, `::slotted`, `::part` and `:host-context` work. The 256 KB bound per sheet stays (`RangeError`); the engine adds its own limits (a text it would charge more than the room is a `RangeError`). The shim's 256-style cap, the scoped `<style>` elements in the head and `scope.rs`'s rewrite are not used (`scope::rules` still splits the text for `cssRules`). A sheet object's collection puts its engine handle on a list the next bound call releases (`SheetFin`, `sheet_release`); the engine frees the sheet when no scope adopts it.
- **Slots:** `HTMLSlotElement` (`name`, `assignedNodes`, `assignedElements`, both with `{ flatten }`), `Element.assignedSlot` (`null` for a slot in a closed root) and `slot` reflect the engine's distribution; layout and hit testing follow it (a slotted child is laid out in the component, the slot's fallback shows when nothing is assigned). **`slotchange`** (bubbles, not composed) is fired from a microtask, as DOM's "signal a slot change": the checkpoint every bound call passes (`wc::reactions`, after the custom element reactions) asks the engine for the slots that changed (`take_slot_changes`, at most 1024 between two asks), adds them to a pending list and queues one microtask (the page's original `queueMicrotask`) until it runs; it fires once per slot in order. A listener that changes an assignment again gets its event in a later microtask, never from inside its own call. The host asks only once a `slotchange` listener or handler exists (the first one drops the engine's older list), so pages without one pay nothing.
- **`activeElement`:** `document.activeElement` is the focused node retargeted against the document (its outermost host, for closed roots too), and a root's `activeElement` the focused node retargeted against that root (`null` when the focus is outside it).
- **Events:** the path is the composed path (`composed_parent`, a root's host, a slotted node's slot; an unslotted light child falls back to its light parent). For each listener `target` and `relatedTarget` are retargeted against the listener's tree, `eventPhase` is `AT_TARGET` at a host the target was retargeted to, `composed` is read (constructor dict; the core's pointer, mouse, key, focus and input events are composed, `submit`, `change` and `load` are not), and a `composed: false` event stops at its target's root. `composedPath()` lists the path from the target out as the listener sees it, without nodes inside closed roots it is outside of (window and document last); it is empty outside a dispatch, and `target` is `null` afterwards when the event began in a shadow tree. At the target the old order stays (all its listeners in registration order, the capture pass); a retargeted host gets a capture and a bubble pass.
- **`:defined` and `:state()`:** `set_defined` is called when an element is upgraded or made from a defined constructor (custom names start undefined in the engine), `CustomStateSet.add`, `delete` and `clear` call `set_custom_state`. Without the feature neither matches, as before.

**Limits left:**
- Sheets: `media`, `disabled` and `@import` are ignored; `cssRules` is a static list of `{ cssText }` (a rule's text is not checked until the engine parses the joined sheet, so a bad rule is dropped there).
- `delegatesFocus`, declarative shadow DOM (`<template shadowrootmode>`), `Text.assignedSlot` and scoped registries are not built; a wrapper of a root made by anything but `attachShadow` has no `host` or `mode`.
- The events' `relatedTarget` rule that ends the path at the related node (mouseover across a boundary) is not implemented, only the per-listener retargeting.

**Tests:** `host/tests/shadow.rs` (engine only) and the engine rows of `host/tests/wc.rs`: the light DOM does not see the root; slot layout and fallback; `assignedNodes`, `assignedElements`, `assignedSlot` and `slotchange` (once per slot per microtask, no recursion); `activeElement` out of closed roots; a slot moved between roots; ids moved into detached shadow trees; the charge and refusal of distinct adopted lists and shadow `<style>`s; closed roots; scoping (`:host`, `::slotted`, `::part`, nested roots, document rules); one sheet across 20 roots, `replaceSync`, swapping and a collected sheet; retargeting and `composedPath()` for open and closed roots from a real tap; `composed: false` and `relatedTarget`; `:defined` and `:state()`; the Lit-style fixture with a `<slot>` (the slotted child is laid out inside the component and a real tap on it reaches the listener in the component's template). The shim's tests run with the shim only (`not(js-shadow-dom)`).

**Memory against the shim** (`measure shadow-heap`, `testpages/shadow-components.html`: 250 hosts of 50 kinds, 5 instances each, a 12-rule sheet per kind adopted by its instances, two slotted children per host; settled and collected, x86-64 host build, allocator live bytes without the strip cache):

| build | DOM nodes | allocator live | JS heap (QuickJS's count) | rest (engine and DOM, by difference) |
|---|---|---|---|---|
| shim (`js-web-components`) | 3 118 | 6.80 MB | 0.80 MB | 6.00 MB |
| engine (`js-shadow-dom`) | 3 018 | 6.85 MB | 0.67 MB | 6.18 MB |

The engine costs about 0.05 MB more in all (+0.7 %): the engine and DOM part grows by 0.18 MB (the shadow state it keeps out of line, 0.43 MB by the core's own count, and 200 B instead of 192 B on each of the 3 018 nodes, against the shim's 250 container elements, 50 `<style>` elements and 50 scoped copies of each sheet), and the JS heap shrinks by 0.13 MB (no per-tag rewritten text and bookkeeping objects, fewer wrappers). The shim cannot show a slotted child where the engine does, so the page lays out differently. The split of the total into JS and the rest uses QuickJS's own count, so the "rest" includes the JS allocator's overhead. It is one run of one page, not a distribution.

`size_of::<Node>()` is 192 B without the feature and 200 B with it (the pointer to the node's shadow state; the state itself is only held by hosts, roots, slots and sheets' scopes).

## Owner decisions (2026-12-01)


**(a) Which sites run scripts: all of them by default.**
- `Config::scripts` defaults to `All`, covering every origin and `file:` pages; a board can restrict it to `Origins` or turn it `Off`.
- The owner accepted the consequence knowingly: every page with a script, most of Wikipedia included, gets the 1.5 MB reservation and shows 17–32 % less when it is cut.
- Device note: ESPHome v1 loads its script from esphome.io by default, so a panel showing it needs internet access, or the device must embed the script (`js_include`).

**(b) The memory trade:** a 1.5 MB JS reservation out of `page_heap` on script pages is accepted.

**(c) The design and ADR 0011 are accepted.**

**(d) Room on the S3 for J2: leaner bindings first, with no visible loss.** Font options come back only if that is not enough, and `budget.toml` stays. Done in `js-lean` (section 12): it is not enough with the 64 KB margin, so the font options are back with the owner (`js-decide-j2-s3-fonts`).

**Decided earlier** (coordinator, 2026-11-30):
- the swap point is above the bindings (`ScriptHost` and `Dom` in the core, thin rquickjs glue);
- every script runs as deferred, after the cut, with no `document.write`;
- out of memory, three interrupts or the 5 s load budget stop the page's scripts, and the page stays static;
- the S3 CI gates the production `js` image, and the `js-bench` suite runs on the P4 only once it no longer fits;
- script requests are same-origin only;
- the bytecode cache waits for hardware numbers, and `from_bytecode` stays `unsafe` (main since #36);
- the WebSocket client is chosen in chunk 7, Rust by default.

**Accepted limits:**
- layout reads return the last layout;
- selects and sliders cannot be operated by touch until `eng-select-and-range-inputs` is done.
