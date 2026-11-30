# J2: a minimal DOM and web APIs for small scripts (design)

Roadmap node `js-decide-j2-design` (owner decision), chunks `js-j2-*`. ADR: [0011](../adr/0011-script-host-on-the-dom-thread.md) (Proposed). Date: 2026-11-30. This is a design, not an implementation: nothing here is built yet.

Inputs: ADR 0003 (single DOM thread), ADR 0004 (QuickJS-ng through rquickjs, JS on the S3 too), ADR 0009 (Blitz fork), ADR 0010 (storage); [docs/m0/js-spike-results.md](../m0/js-spike-results.md) (the API inventory), [docs/js/quickjs-emulated.md](quickjs-emulated.md) (flash, heap, the open J2 inputs), [docs/m1/truncate.md](../m1/truncate.md) ("Style, then cut").

## Goal and corpus

Scripts on small pages work on the device: the custom dashboard (`testpages/js/dashboard`), Tasmota's root page, ESPHome web_server v1 and htmx 2 (`testpages/js/*`). Targets: touch→pixel p95 ≤ 100 ms and a 24 h soak without leaks. Unsupported APIs exist as stubs that log their first use. Out of scope: modules, shadow DOM, custom elements, canvas, `Intl`, `document.write`, synchronous XHR, layout-forcing reads.

Fixed by the owner: QuickJS-ng via rquickjs is the only C; everything around it is Rust, behind a trait so a Rust engine can replace it. JS runs on the S3 too, within the 8 MiB image budget (0.35 MiB left with the engine). `Limits::page_heap` stays 9 MB of the 12 MB engine heap.

## Short answer

1. **JS runs on the DOM thread, inside `tick()` and input dispatch** (ADR 0003). It is not a task of its own. Each JS entry has a time budget, and each tick has a JS budget.
2. **The engine seam sits above the bindings.** The core gets a `ScriptHost` trait and a `Dom` facade over `NodeHandle`, with no Blitz or engine types. `embedded-browser-js` implements the host with QuickJS. The web-API logic is engine-free Rust, and only a thin glue layer knows rquickjs. A Rust engine would replace that glue, and nothing else.
3. **Bindings:**
   - **Wrappers:** one wrapper per node, so `===` and expandos work; htmx keeps its state in `elt["htmx-internal-data"]`.
   - **Identity map:** the map from handle to wrapper is weak. What keeps a wrapper alive is its tree's anchor: the document for nodes in the document, the root's wrapper for a detached tree. The anchor and its members reference each other, so QuickJS frees a detached tree's wrappers together once nothing outside the tree reaches any of them.
   - **Listeners:** they live on the wrapper as JS data, so QuickJS's cycle collector sees them.
   - **Freeing nodes:** JS only ever detaches nodes. A sweep after each JS turn frees detached subtrees that no wrapper reaches.
4. **Scripts run once the page is styled and cut,** in tree order, all as if `defer`. Then come `DOMContentLoaded` and `load`. Scripts that were cut away, or lie past a parse stop, never run.
5. **Memory:**
   - **Reservation:** on a page with scripts, the cut reserves `Limits::js_heap` (1.5 MB on the P4) out of `page_heap`, as a fixed amount the way it reserves for CSS. `JS_SetMemoryLimit` is set to that amount.
   - **Charged to the page budget:** detached nodes, and the text and attribute bytes that scripts write. Script sources waiting to run are capped in total.
   - **Rust-side state** is bounded by counts.
   - **Out of memory** (a null exception) stops the page's scripts, and the page stays as a static page.
   - **Navigation:** the context and runtime are dropped when a navigation starts, together with the old document.
6. **Network:**
   - **Requests:** fetch and XHR use `Net::fetch` through the cache, cookie and decoding layers.
   - **Streams:** `Net` gets one streaming primitive for EventSource and WebSocket, with "unsupported" defaults. EventSource parsing and reconnects are host-side Rust. WebSocket framing is the adapter's job.
7. **Bytecode cache:** cached in `BlobStore` under a keyed hash of the source. An entry carries the build id and a SipHash-128 MAC under a per-device secret. `from_bytecode` becomes `unsafe`, and only the verifier calls it.
8. **Flash on the S3: estimated +165 to 300 KB for all of J2, against 362 KB left.** Chunk 3's size probe measures the cost of real bindings (`innerHTML`, `querySelector`, one event), so the estimate becomes a number before the bulk is written.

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

The budget is the existing interrupt (`Limits::time`, uncatchable). An entry that runs past it ends as a JS error, which is logged. A page interrupted three times has its scripts stopped (section 5).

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
- **No layout inside JS.** JS never runs `resolve()` (it runs the cut), so layout reads (`getBoundingClientRect`, `offsetWidth`, `clientHeight`) return the last layout's boxes, possibly stale, never a forced layout. None of the four corpus scripts reads layout in the logged paths; htmx's `scrollIntoView` and `getBoundingClientRect` are on modifiers the corpus does not use.
- **Navigation and teardown are queued.** `location.href = …`, form submits and `location.reload()` are queued like `QueueNav` and run after the JS entry returns. Dropping the document or the context never happens inside a call into JS.
- **Stack:**
  - Without rquickjs's `parallel` feature, the stack top is set only when the runtime is created (`runtime/raw.rs: update_stack_top`). So every entry calls `JS_UpdateStackTop` itself, and the 256 KB JS stack limit (M0) counts from the entry point.
  - Native calls made from JS (fragment parsing, selector matching) run on top of that stack.
  - The engine thread's 512 KB stack (`ENGINE_STACK`, both boards) holds the deepest entry (dispatch inside Blitz's event driver), plus 256 KB, plus native headroom. Chunk 3 measures it on both chips, and H1 confirms it on RV32.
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
  - `Engine` keeps compile, bytecode and limits. **Owner question 1.**

### Script loading order

1. **The parse is unchanged** (chunked, with its stop). `<script>` text stays in the DOM, and the parser counts it as neither text nor CSS.
2. **First resolve:** the page is styled and cut as today. The cut's budget subtracts `js_heap` when the kept tree has a classic script or an inline `on*` handler, and the host is enabled (section 4).
3. **The kept tree's scripts are collected in tree order.**
   - Collected: classic scripts, meaning no `type` or a JavaScript MIME type.
   - `type="module"` is logged and skipped, so `nomodule` scripts run.
   - Inline scripts take their text.
   - `src` scripts are fetched through the subresource path: they count in `Limits::subresources`, and the new `Limits::script_bytes` (512 KB) caps each one. The bytecode cache is consulted once the source is in (section 7).
4. **Run:** once every script is in, or has failed (a failed script is skipped and logged), they run in tree order.
   - `async` runs like `defer`, since order is the simplest correct choice.
   - `document.readyState` is `interactive` while they run. Then `DOMContentLoaded` fires on the document and bubbles to `window`.
5. **`load`:** fires on `window` (with `readyState = complete`) at the first tick after `DOMContentLoaded` with no subresource in flight.
6. **Same tick:** if the scripts mutated the DOM, the tick resolves again once. For inline or cached scripts, the first frame on screen already shows their effect.

**Not done:**
- Scripts never block parsing, so there is no `document.write`. It is a logged no-op.
- A script element after the cut, or past a parse stop, never runs.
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
  2. `fit_page`, which re-checks the cut (below);
  3. restyle damage plus the diff of every box's rect, which gives the damage rects;
  4. banded re-raster.

  A class toggle, a text change and a list insertion were measured in M1 at 9 %, 0.5 % and 85 % of the screen. A JS mutation lands on exactly that path.
- **Inline style:** `style.x = v` maps to `set_style_property` and `remove_style_property`. `classList`, `dataset` and `style` are small live views, a wrapper per element made on first use, over the attribute.
- **Selectors:** `querySelector(_all)`, `matches` and `closest` use Blitz's `selectors` code. The corpus needs `#id`, `.class`, tags, attribute selectors with quotes and escapes, compound and descendant selectors, lists and `:not()`, and all are covered (M0). `querySelectorAll` returns a static list.
- **Serialising:** `innerHTML` and `outerHTML` reads use `Node::write_outer_html` (blitz-dom `node/serialize.rs`).

### The cut and script mutations

- **Every resolve re-checks the cut, so scripts are covered.**
  - A script that reveals hidden content (`hidden = false`, a class that turns `display: none` off) or adds nodes is charged by `fit_page` before the next layout.
  - When that passes the budget, the end of the document is cut, exactly as for a late stylesheet (test `content_shown_after_the_cut_is_charged`).
  - Cutting only removes content, so a page cannot oscillate, but content that was cut does not come back.
  - Wrappers of nodes the cut removed become dead handles (above).
- **The "cut short" figure:** the note's "shown of total bytes" figure maps slab slots to parse byte marks. Nodes created by scripts reuse slots, so that mapping is meaningless once scripts have run. After the page's first script, a later cut writes the note without a byte figure.
- **Bytes that cross the facade are charged:**
  - **Detached nodes:** at the unstyled node weight (380 B, the "makes nothing" unit of the styled bound), plus 2 B per byte of their text and attributes (the parse bound's text weight).
  - **Connected nodes:** text is already charged by the styled bound. Attribute bytes are not (`cost.rs` has no attribute weight, and on parsed pages `document_bytes` bounds them), so the facade keeps a per-page total of the attribute bytes scripts add, charged at 2 B per byte.
  - **Over the budget:** `fit_page` counts these in the ledger, and a facade call that would pass the budget throws a `RangeError` ("page heap exhausted"), which is logged. A single string crossing the facade is at most `script_bytes`.

  Without this, JS could fill Blitz's slab with detached nodes, or a `setAttribute` loop could fill attributes, while its own heap, which sees only wrappers and short strings, stays small.
- **Script sources waiting to run** are capped in total at `js_heap`. They must fit in the JS heap once compiled anyway; past it, later scripts fail and are logged.

## 4. Memory

The 12 MB engine heap is 2.0 MB fixed, plus `page_heap` (9 MB), plus 1 MB of margin for shapes the fit has not seen (docs/m1/truncate.md).

- **`Limits::js_heap`, default 1.5 MB on the P4:**
  - **Reserved on script pages:** on a page whose kept tree has a classic script or an element with an `on*` attribute (the first cut's walk checks both), and whose host is enabled, `fit_page`'s budget is `page_heap − rules − images − reserve − js_heap`. A script page shows up to 7.5 MB of laid-out page. A page without scripts loses nothing.
  - **Fixed, not live:** it is a fixed reservation, as `css_reserve` is. Charging the live JS heap would make the cut depend on GC timing. The reservation is deterministic.
  - **The JS limit:** `JS_SetMemoryLimit(js_heap)`. QuickJS counts every allocation it makes through rquickjs's allocator hook: runtime, context, wrappers, strings and bytecode.
  - **Why 1.5 MB:** htmx peaks at 959 KB with source and 817 KB from stripped bytecode (quickjs-emulated). Native wrappers are smaller than the M0 stub's JS objects, so 1.5 MB leaves about 0.7 MB for growth in a 24 h run. **Owner question 2:** take 1.5 MB from `page_heap` on script pages. The S3 boards set their own (smaller) limits.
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
  - **On any out-of-memory error,** the host runs a GC. If the heap is still above 75 % of `js_heap`, it stops the page's scripts:
    - timers are cleared, requests cancelled and streams closed;
    - wrappers are released, the context and runtime are dropped, and detached nodes are freed;
    - the document stays as it is, a static page that still renders, scrolls and follows links.
  - Below 75 %, the error is logged as an ordinary JS error.
  - Three interrupts on one page stop its scripts the same way. The board log gets one line. **Owner question 4.**

## 5. API surface for the corpus, in phases

The union of the four items is 143 logged paths on 35 interfaces, about 100 distinct members (M0 report), plus names used only with `instanceof`. M0 marks the list as a floor: collections returned as plain arrays were not logged member by member. Phases follow the corpus, so each ends with items that run.

| phase | members | corpus that runs after it |
|---|---|---|
| **P1 host and DOM core** | `console`; `setTimeout`, `clearTimeout`, `setInterval`, `clearInterval`, `queueMicrotask` (native); script loading, `DOMContentLoaded`, `load`, `readyState`.<br>`Document`: `body`, `head`, `title`, `documentElement`, `activeElement`, `getElementById`, `querySelector(All)`, `createElement`, `createTextNode`, `createDocumentFragment`.<br>`Node`: `nodeType`, `parentNode`, `parentElement`, `childNodes`, `first/lastChild`, `next/previousSibling`, `appendChild`, `insertBefore`, `removeChild`, `replaceChild`, `cloneNode`, `textContent`, `isConnected`, `getRootNode`, `isSameNode`, `contains`.<br>`Element`: `id`, `className`, `tagName`, `classList` (`add`, `remove`, `toggle`, `contains`, `length`), `attributes`, `get/set/has/removeAttribute`, `children`, `firstElementChild`, `matches`, `closest`, `querySelector(All)`, `innerHTML`, `outerHTML`, `insertAdjacentHTML`, `remove`, `before`/`after`/`append`/`prepend`.<br>`HTMLElement`: `style` (property set and get, `cssText`), `dataset`, `hidden`, `innerText` (set as `textContent`).<br>Form controls: `name`, `value`, `checked`, `form`, `HTMLFormElement.elements`.<br>`HTMLTableElement.rows`, `HTMLTemplateElement.content`, `DOMParser.parseFromString` (text/html). | Tasmota's and ESPHome's DOM parts, the dashboard without network |
| **P1 events** | `EventTarget` (`add/removeEventListener` with capture, once and passive accepted, `dispatchEvent`) on nodes, `document` and `window`; `Event` (`type`, `target`, `currentTarget`, `bubbles`, `cancelable`, `defaultPrevented`, `preventDefault`, `stopPropagation`, `stopImmediatePropagation`, `detail`), `CustomEvent`, `MouseEvent` fields (`clientX/Y`, `button`), `KeyboardEvent.key`, `MessageEvent.data`, `ProgressEvent` (`loaded`, `total`, `lengthComputable`).<br>Handler properties and inline `on*` attributes, compiled on first dispatch as `function(event) { with (document) with (this.form || {}) with (this) { … } }` (Tasmota's slider uses `value` as a bare name). | the same, interactive |
| **P2 network** | `XMLHttpRequest` (async only: `open`, `send`, `abort`, `setRequestHeader`, `getResponseHeader`, `getAllResponseHeaders`, `overrideMimeType`, `readyState`, `status`, `statusText`, `response`, `responseText`, `responseURL`, `timeout`, `withCredentials`, `upload` as an inert target, `on*` and `readystatechange`, `load`, `error`, `abort`, `timeout`, `loadend`); `fetch` with `Request` and `Response` (`ok`, `status`, `headers`, `text`, `json`), `Headers`, `AbortController` (signal on fetch); `FormData` (`append`, `delete`, `get`, `has`, `set`, `forEach`, `keys`, `entries`, built from a form), `URL` and `URLSearchParams` (on the `url` crate the core already links); `EventSource` (`onmessage`, named events, `readyState`, `close`, reconnect with `retry` and `Last-Event-ID`); `WebSocket` (`send` text and binary, `close`, `readyState`, `onopen`, `onmessage`, `onclose`, `onerror`, `binaryType = "arraybuffer"`). | all four items |
| **P3 the rest** | `localStorage` and `sessionStorage` (`getItem`, `setItem`, `removeItem`, `clear`, `key`, `length`); `location` (`href`, `origin`, `protocol`, `host`, `hostname`, `port`, `pathname`, `search`, `hash`; setting `href` and `assign`/`replace`/`reload` navigate, queued); `history` (`pushState`/`replaceState` update `location` without loading, `back` → `Browser::back`, `popstate`); `CSS.escape`; `XPathEvaluator` and `document.evaluate` (empty results: htmx looks up `hx-on:` attributes and accepts none); `getBoundingClientRect` (last layout), `scrollIntoView` (scrolls to the last layout's box), `focus`, `blur`; `innerWidth`/`innerHeight`, `devicePixelRatio`, `navigator.userAgent`/`onLine`, `performance.now` (QuickJS has it, on the engine clock); `requestAnimationFrame` (a 16 ms timer); scripts inserted by JS (only if the corpus needs it). | the corpus with every logged path, plus the soak |
| **stub-and-log (all phases)** | A table of known-but-unmodelled names: `MutationObserver`, `IntersectionObserver`, `ResizeObserver`, `matchMedia` (matches false), `getComputedStyle` (inline style only), `Blob`, `File`, `ShadowRoot`, `Element.animate`, `getContext`, the form validation API (`willValidate` and others: false or empty), `selectionStart`/`End`. Each returns a callable, constructible stub whose members are further stubs (the M0 stub DOM's model), and its first use per page is logged. Unknown globals stay `undefined`, so `typeof` checks and UMD wrappers take the right branch; unknown members of DOM objects are `undefined`, as in a browser (pages probe expandos). | — |

**Events from the core:**
- **Existing kinds** (`EventKind`): pointer down, up and cancel, click, keydown, input, focus and blur.
- **`submit`** (cancelable): dispatched to the form owner when a click on a submit button or an Enter in a single-field form gets past JS's own handlers. If JS prevents it, the click's or key's default action is prevented too, which is the only way to stop Blitz's `submit_form`. This needs no fork, and htmx's `hx-post` forms rely on it.
- **`change`:**
  - for checkboxes and radios, after the default action toggles them;
  - for text inputs, on blur if the value changed since focus;
  - for selects and range inputs, when their value changes.
- **Possible caveat:** I did not find select or range interaction in blitz-dom's event code (to be confirmed in chunk 4). If Blitz lacks it, ESPHome's mode select and Tasmota's slider run their handlers only when changed programmatically, and touch cannot operate them: an engine gap, owner-visible, tracked as its own node if confirmed.

Not in J2:
- **`Intl`** (absent in QuickJS-ng);
- **`TextEncoder`/`TextDecoder` and `structuredClone`** (not in the corpus; cheap to add later);
- **`Worker`, `IndexedDB`, `navigator.serviceWorker`** (left `undefined`);
- **CORS:** not enforced. The corpus pages talk to their own origin on the LAN. The cookie jar sends matching cookies with every request (`withCredentials` and `credentials` are accepted and ignored), which is the jar's existing `SameSite` gap. It is recorded in the ADR.

## 6. Network, timers and streams on `Net`

- **Requests:** fetch and XHR call `HostNet::fetch`, which is `Net::fetch` behind the core's existing layers: HTTP cache, then cookies and `Accept-Encoding` (wire), then decoding.
  - Requests from JS skip the cache's back-navigation `allow_stale`, and their responses are cached by the usual rules.
  - `Request::max_bytes` = `script_bytes`.
  - JS cannot set `Cookie`, `Host`, `Accept-Encoding`, `Content-Length`, `Connection` or `Origin` (the Fetch API's forbidden list); the core sets them.
  - `Method` gains `Put`, `Delete`, `Patch`, `Head` and `Options`. That is an API change, made while nothing is published (htmx's `hx-put` and `hx-delete`; the corpus uses GET and POST only).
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
  - **WebSocket:** framing, ping and pong and the close handshake stay in the adapter. On the device that is ESP-IDF's `esp_websocket_client` over the `esp_transport` that `esp_http_client` already links (owner question 7); in the simulator it is `tungstenite`, host only.
  - **EventSource:** the adapter streams the body of a GET. The host's engine-free Rust parses the text event stream (`event`, `data`, `id`, `retry`) and reconnects with `Last-Event-ID` after the `retry` delay (default 3 s).
- **The wire layer applies to both:** cookies on the handshake and the request, and `Set-Cookie` from the handshake response. The HTTP cache never sees streams.
- **`tick` drains streams** with `poll_stream` after `poll`, within the tick's JS budget. A stream's events wait in its queue, which is bounded at 64 KB; past that, a WebSocket closes with 1009 and an EventSource reconnects.
- **Timers:** a min-heap on the engine clock in the host. Nested timers are clamped to 4 ms, as in browsers, and `setInterval` to at least 10 ms. A tick runs the due timers in order within its budget.
- **`localStorage`:** a `BlobStore` blob per origin, key `ls.<16 hex of the origin's hash>`.
  - It is loaded on first use and written at most once per tick when changed, as `cookies.jar` is. `NoStore` keeps it in RAM.
  - `sessionStorage` is in RAM for the `Browser`'s life.
- **Keys:** the `ls.` and `jsbc.` prefixes cannot collide with the HTTP cache's keys (16 hex digits, then `.h` or `.b`) or with `cookies.jar`.

## 7. Bytecode cache

- **Threat model:**
  - The store is an SD card (ADR 0010), which anyone with the device in hand can rewrite.
  - `JS_ReadObject` does not validate its input, so forged bytecode is native code execution, and corruption is a crash.
  - A plain checksum stops corruption, not forgery. **Decision: a keyed MAC under a per-device secret** (owner question 5).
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
- **`Engine::from_bytecode` becomes `unsafe`**, and its contract is "bytes from `to_bytecode` of this build".
  - The only caller is `bytecode::load(&Verified)`.
  - `Verified` can only be built by the function that checked the MAC, the build id and the length.
- **Policy:**
  - Scripts under 2 KB are not cached, because they compile faster than a store read.
  - Bytecode is stripped (no source kept), so htmx saves 141 KB of heap. `Function.prototype.toString` then returns a stub body, which none of the corpus uses (M0).
  - An entry that fails the check is removed and the script is compiled. It is written back after a successful compile, at most one per tick.

## 8. Flash on the S3

There is no measurement yet. The estimate is per member, from code shape, at `opt-level = "s"`, fat LTO and Xtensa:
- **Bound members:** about 0.3–0.6 KB each for the rquickjs trampoline, the argument conversion and the facade call;
- **Facade members:** about 0.3–0.8 KB each over Blitz calls that are already linked: selectors, html5ever fragment parsing, the serializer, the `url` crate.

**The "already linked" basis is not checked.** The engine never sets `html_parser_provider`, and nothing calls the serializer, so fragment parsing and `write_outer_html` are probably dead-stripped from today's image. Chunk 3's size probe replaces these guesses with a number before chunks 4 and 5 are written:
- It binds members that pull in real code: `innerHTML` get and set, `querySelector`, `addEventListener` with a dispatched click, and a few trivial getters.
- It measures the image delta with `espflash save-image` and refits the table.

| phase | estimate | basis |
|---|---|---|
| P1 host: trait, facade read side, script loading, timers, console, sweep, bytecode cache | 30–50 KB | about 40 facade and host functions, SipHash (shared) |
| P1 DOM core and events, about 100 bound members | 70–130 KB | 100 × 0.3–0.6 KB glue, plus facade writes, events, inline handler compile |
| P2 network: XHR, fetch, Headers, FormData, URL, URLSearchParams, EventSource, WebSocket | 35–60 KB | about 60 members, SSE parser, stream plumbing in the core |
| P2 device WebSocket client (`esp_websocket_client`, C) | 10–20 KB | its own code; `esp_transport` is already linked by `esp_http_client` |
| P3 storage, location, history, CSS.escape, XPath stub, stub table | 15–35 KB | about 40 members, mostly trivial |
| **total** | **165–300 KB** | against **362 KB left** on `s3-qemu-browser` with the engine |

- **It fits, with little to spare.** If chunk 3's measurement points past the room, the trims, in order of size, are:
  - drop QuickJS's `JS_ComputeMemoryUsage` and its `fprintf` family (about 26 KB, quickjs-emulated);
  - cut BigInt and regexp intrinsics (a fork that stubs intrinsics);
  - trim fonts and Stylo tables.

  `budget.toml` is not raised without the owner (ADR 0004).
- **The measurement suite no longer fits once J2 lands.** `js-bench` (+237 KB) has only 124 KB left on the S3 today. So the S3 CI gate moves to the production `js` image (engine plus J2), and `js-bench` keeps running on the P4 QEMU only, or as a reduced suite on the S3. **Owner question 6.**
- **The P4 has room:** 1.23 MiB is left with the engine.

## 9. Test plan

- **Host, core** (`crates/embedded-browser`, no C):
  - a Rust mock `ScriptHost` checks the hook: script order, `defer`, `async` and `module` handling, `DOMContentLoaded` and `load` timing, scripts past the cut and past a parse stop not running, and the `js_heap` reservation shrinking the cut deterministically;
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
  - **ESPHome's log:** whether its handler appends to `<pre id="log">` without bound is to be confirmed on the fetched script in chunk 6. If it does, its steady state is the cut (newest lines fall off the end), and the soak asserts that each log event's time stays bounded once at the cut. This needs checking, since `innerHTML +=` re-serialises the whole log.
- **QEMU:**
  - **P4** (`-icount`): the corpus through the real `Browser` with JS, for instruction counts of page load, cached load and touch→pixel per tap, converted as in quickjs-emulated.
  - **S3:** the dashboard golden after its scripts ran against the fixture net, the size gate on the `js` image and the realign scan.
- **Hardware (H1):** touch→pixel p95 ≤ 100 ms, measured from the touch interrupt to the panel flush of the damage over the corpus taps, and the 24 h soak on the P4 with a real Tasmota or ESPHome device and the dashboard against a test server. The S3 follows when its boards exist.

## 10. Implementation chunks

| # | node | chunk | lane | depends on | parallel with |
|---|---|---|---|---|---|
| 0 | `js-decide-j2-design` | owner accepts this design and ADR 0011 (questions below) | owner | — | — |
| 1 | `js-j2-script-hook` | core: `ScriptHost`, `NoScripts`, `HostCx`, the `Dom` facade over `DocumentMutator`, `HtmlProvider` in `DocumentConfig`, script collection and order, `js_heap` and `script_bytes` limits, the detached-node charge, `next_wake`, `submit` and `change` synthesis; mock-host tests | host | 0 | 2 |
| 2 | `js-j2-net-streams` | core and sim: `Method` additions, the stream API with defaults, wire layer for streams, routing host requests by `ReqId`; `SimNet` streams (tungstenite); a fixture `Net` for tests | host | 0 | 1 |
| 3 | `js-j2-quickjs-host` | `embedded-browser-js`: `QuickJsHost` (runtime per document, entry guard with the `HostCx` pointer, `JS_UpdateStackTop` and budgets), timers, console, microtasks, OOM and interrupt policy, bytecode cache with SipHash MAC, `unsafe from_bytecode`; **S3 size probe** (`innerHTML` get and set, `querySelector`, one event and a few getters; image delta, refit section 8); stack depth on both QEMUs | host, with one docker run | 1 | — |
| 4 | `js-j2-dom-bindings` | wrappers, prototypes, weak identity map with tree anchors, sweep and GC; P1 DOM core and events (dispatch through the adapter, inline handlers with scope); stub-and-log table | host | 3 | 5 |
| 5 | `js-j2-network-apis` | P2: XHR, fetch, Headers, AbortController, FormData, URL, URLSearchParams, EventSource (parser, reconnect), WebSocket | host | 2, 3 | 4 (separate modules; one shared registration list) |
| 6 | `js-j2-corpus-soak` | P3 members, `localStorage` on `BlobStore`; the corpus tests with the fixture oracle, the virtual 24 h soak, the heap-cap script cases | host | 4, 5 | — |
| 7 | `js-j2-on-device` | `EspNet` streams (`esp_websocket_client`, streaming GET for SSE), board wiring (`js` feature builds `QuickJsHost`, NVS secret), the S3 gate on the `js` image, the corpus in both QEMUs | docker | 6 | — |
| 8 | `js-j2-hardware-targets` | touch→pixel p95 and the 24 h soak on the P4 | hardware | 7, `js-j1-quickjs-on-p4` | — |

- **The host chunks do not wait for hardware.** Only chunk 8 needs H1, through J1's node.
- **Chunks 1 and 2** touch different files (`engine.rs` and `lib.rs` against `net.rs`, `wire.rs` and the simulator), so two workers can run at once.
- **Chunks 4 and 5** share only the global registration list.
- **Chunk 3's size probe** is the one design-shaping result left: if it points past the S3's room, the phases are reordered or trimmed before chunks 4 and 5 start.

## Owner questions

1. **Where the "replaceable engine" seam sits.** Recommendation: `ScriptHost` and `Dom` in the core, the web-API logic in engine-free Rust, and thin rquickjs glue. Replacing the engine means rewriting the glue. The alternative widens the `Engine` trait into an engine-neutral value, function and class API: more code and more flash for a replacement that may never come.
2. **`js_heap`:** 1.5 MB reserved from `page_heap` on script pages, so they lay out up to 7.5 MB. Recommendation: yes, 1.5 MB on the P4. The S3 value is set with its page budget.
3. **Every script runs as deferred, after the cut:** no `document.write`, scripts see the whole kept DOM, and scripts after the cut never run. Recommendation: yes. This is what the spike ran, and the corpus passed.
4. **Out of memory or three interrupts stop the page's scripts,** and the page stays as a static page. Recommendation: yes. The alternative, reloading the page, can loop.
5. **Bytecode integrity:** a keyed MAC under a per-device secret in NVS. The alternative, a plain checksum, trusts the SD card. Recommendation: the MAC. It costs nothing in flash (`siphasher` is already linked).
6. **S3 CI:** gate the production `js` image, and run the `js-bench` suite on the P4 only once J2 makes it too big for the S3. Recommendation: yes. The budget stays at 8 MiB.
7. **Device WebSocket client:** ESP-IDF's `esp_websocket_client` (C, platform, about 10–20 KB) or Rust `tungstenite` (about 40–60 KB with its dependencies). Recommendation: `esp_websocket_client`, since the adapter already uses ESP-IDF's C HTTP client.
8. **Caveats to accept:**
   - CORS is not enforced, and cookies go with every matching request.
   - Layout reads return the last layout.
   - If Blitz has no select or range interaction (to be confirmed), ESPHome's select and Tasmota's slider cannot be operated by touch until that engine gap is filled.
