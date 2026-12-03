# 0011. Script host on the DOM thread

Status: Accepted (owner, 2026-12-01)
Date: 2026-11-30

## Context
J2 gives small scripts (custom dashboard, Tasmota, ESPHome v1, htmx) a DOM and web APIs on QuickJS-ng (ADR 0004), on the single DOM thread of ADR 0003. Event handlers must decide `default_prevented` before Blitz's default action, and DOM reads are synchronous. htmx keeps state in expandos on elements and swaps content every few seconds, so wrapper identity and node lifetime decide whether a 24 h soak leaks. The S3 has about 362 KB of flash left with the engine. The cut (docs/m1/truncate.md) must keep bounding the page when scripts add or reveal content. Design: docs/js/j2-design.md.

## Decision
- **Which pages:** scripts run on every site by default (owner, 2026-12-01). `Config::scripts` is the switch:
  - `All` (the default) covers every origin, `file:` pages included;
  - `Origins(list)` restricts scripts to the listed origins, and its entry `file:` covers local pages;
  - `Off` turns them off.

  A page the policy excludes gets no JS runtime and no reservation.
- **Threading:** JS runs on the DOM thread, entered from `tick()` (scripts, timers, network and stream events, microtasks) and from input dispatch. It is never a task of its own.
  - Each entry has an interrupt budget, and each tick a JS budget.
  - JS never triggers a layout: layout reads return the last layout.
  - Navigation is queued until the entry returns.
  - `Browser::next_wake()` reports the next timer, and `is_idle()` ignores timers and streams.
- **Seam:** the core defines `ScriptHost` and a `Dom` facade over `NodeHandle`, with no Blitz or engine types; `Browser` gets a defaulted parameter `H = NoScripts`.
  - `embedded-browser-js` implements the host. The web-API logic is engine-free Rust, and only a thin glue layer uses rquickjs.
  - `Engine` keeps compile, bytecode and limits.
- **Bindings:**
  - **Wrappers and identity:** one wrapper per node, in a weak identity map.
  - **What keeps wrappers alive:** their tree's anchor (the `document`, or the root of a detached tree). The anchor and its members reference each other through `gc_mark`, and wrappers move between anchors when JS inserts or detaches nodes.
  - **Listeners** are stored on the wrapper as JS data. A detached tree, with its listeners and cycles, is collected as a whole once nothing outside it reaches it.
  - **Node lifetime:** JS only ever detaches nodes. A sweep after each JS turn frees detached subtrees that no live wrapper reaches.
  - **Mutations** go through Blitz's `DocumentMutator` and the existing restyle, cut and damage path. Each one leaves relayout damage, so the cut's `layout_may_change` skip (#36) never misses a script change.
- **Scripts:** classic scripts of the kept tree run in tree order, all as deferred, after the first style and cut; then `DOMContentLoaded` and `load`. There are no modules and no `document.write`.
  - If the cut or the parse stop dropped any script, none runs, and the page is cut again without the reservation.
  - JS time is capped at 5 s per page load, and each script at 2 s.
- **Memory:**
  - **Reservation:** on script pages the cut reserves a fixed `Limits::js_heap` (1.5 MB on the P4) out of `page_heap`, and `JS_SetMemoryLimit` gets the same value.
  - **Charged to the page budget:** detached nodes, and the text and attribute bytes that scripts write. The host's Rust-side state is bounded by counts.
  - **Out of memory and runaways:** an OOM (a null exception) that a GC cannot relieve, three interrupts, or the 5 s load budget stop the page's scripts; the page stays static.
  - **Slab slots:** `fit_page` stops assuming that slab slots follow parse order (its marks, `data-shown` and `slab_cost`); script-created nodes break it.
  - **Stack:** the DOM thread's stack grows from 512 to 768 KB, to be measured and set in the host chunk.
  - **Navigation:** a runtime and context per document, dropped when the navigation starts.
- **Network:** fetch and XHR use `Net::fetch` through the cache and cookie layers. Every request, socket and stream a script makes is same-origin with the page, so there is no CORS; the four corpus scripts make no cross-origin call. Script `src` may be on any origin (ESPHome v1 loads its script from esphome.io).
  - `Net` gains defaulted stream methods (`open`, `send`, `close`, `poll_stream`) for EventSource and WebSocket.
  - EventSource parsing and reconnects are host Rust; WebSocket framing stays in the adapter. The device client is chosen by measured S3 flash, Rust (`tungstenite`) by default.
  - `Method` becomes `#[non_exhaustive]` and gains `Put`, `Delete`, `Patch`, `Head` and `Options`.
- **Bytecode cache (a later chunk, built only if hardware shows that compile time matters):**
  - **Key:** `BlobStore` key `jsbc.<keyed source hash>`.
  - **Entry:** build id plus a SipHash-128 MAC under a per-device secret (`Config::store_secret`, kept in NVS on the boards). With no secret, the cache is off.
  - **Trust:** `Engine::from_bytecode` is `unsafe` (main, #36), and only the verifier will call it.

## Consequences
- No locks and no mirrored DOM. A slow handler delays a frame, bounded by its budget.
- Replacing QuickJS means rewriting the glue, not the web APIs or the facade.
- **Costs on script pages** (every page with a script under the default policy, most of Wikipedia included; accepted knowingly by the owner):
  - they lay out at most 7.5 MB instead of 9; measured on the heap-cap and Wikipedia pages, those that are cut show 17–32 % less (docs/js/j2-design.md section 0);
  - scripts written for desktop browsers meet J2's small API surface; what fails is logged, and the page stays static;
  - content that scripts reveal past the budget is cut, and does not come back.
- **A cost per mutation:** inserting or detaching a subtree moves its wrappers between anchors.
- **No cross-origin requests:** a dashboard served from another host than its API would need cross-origin access, which J2 does not give.
- **Blitz cannot operate `<select>` or `<input type=range>`** (fork pin `6ab4e72b`). Roadmap `eng-select-and-range-inputs` tracks that gap.
- **Flash:** an estimated 155–330 KB on the S3; the size probe in the QuickJS host chunk measures it. Once J2 lands, the measurement suite (`js-bench`) no longer fits on the S3, and its CI gate moves to the production `js` image.
- **No new crates in the core:** `siphasher` is already locked. `tungstenite` comes in for the simulator, and on the device too if the S3's flash allows it.

## Amendment (2026-12-01): one budget for the page and its scripts
Owner decision. The decision's fixed reservation now holds for the first cut only; from the first page script on, the page and its scripts share `page_heap` (docs/js/j2-design.md section 4, "Amended"):
- **Invariant:** the page's ledger plus the live JS bytes stays within `page_heap`.
- **First cut:** cut with `Limits::js_heap` held back, as decided, because scripts run after it. No page shows less than before. The hold-back is released just before the scripts start.
- **From then on:** DOM writes are checked against the live JS bytes. The JS limit is what the page and the DOM charge leave, set at every entry and lowered after every charge.
- **The meter:** `ScriptHost::meter() -> Option<JsMeter>`, in which the host counts its heap. Its allocator refuses past the meter's limit; this replaces `JS_SetMemoryLimit(js_heap)` as the cap. `ScriptHost::gc()` lets the core ask for a collection before it cuts the page for JS bytes.
- **Consequences:**
  - Later cuts depend on GC timing; the first cut stays deterministic.
  - A cut page's scripts get the hold-back's room, which settles the open "no room for script-created nodes on a cut page" item.
  - A full GC of a multi-MB heap may pass the 30 ms tick budget on the P4 (an estimated 25–100 ms at 5 MB). A ceiling on the JS share is open.

## Amendment (2026-12-02): the scripts' share of the shared budget
Proposed in the fix of `js-defect-esphome-log-stop` and `js-defect-node-flood-slab`, for the coordinator's and the owner's review (docs/js/j2-design.md section 16). The first amendment's invariant (ledger plus live JS bytes within `page_heap`) holds; what the page side may take of it changes:
- **A claim, not just the live bytes:** DOM writes, later cuts and resource deliveries leave the scripts their live bytes, plus `js_slack` (an eighth of the heap, 64 KB to 1 MB), plus two copies of the longest string that crossed the facade on the page. The page's own writes can no longer leave the JS heap out of memory: a full page refuses its writes (`RangeError`), and its scripts keep running.
- **Out of memory stops the scripts only when the heap, after a collection, cannot take `js_slack` more** (the 75 % of the limit before). The page side always leaves that much, so only the scripts' own bytes get there.
- **Three interrupts within a minute** of engine clock stop the scripts, not three over the page's life: a handler whose work grows with the page may pass its budget now and then.
- **The facade recounts** the page from the tree when a write would not fit or the JS limit gets tight, so charges that only grow between two cut checks (repeated `innerHTML +=`) no longer fill the budget with copies that are gone.
- **Slots:** facade creates stop at `Limits::dom_nodes` slab slots, and one that would double the slab's buffer needs room for the new buffer.

Consequences: a page whose scripts hold most of the room loses that slack of laid-out content at its next cut; a page that reads or writes long strings keeps two of them as slack for its life.

## Amendment (2026-12-03): ES modules and inserted scripts (proposed)
Proposed for the owner's review with `js-modules` (docs/js/j2-design.md, section 18). The decision's "there are no modules" holds without the cargo feature `js-modules`; with it:
- **Modules run** (`<script type="module">`, `import`, `import()`, `import.meta`), and so do script elements JS inserts. Module scripts keep the page order (deferred), `nomodule` ones are skipped.
- **The host fetches a module's static graph before it compiles any of it** (QuickJS resolves static imports at compile time through a synchronous loader), with a lexer for the specifiers; `import()` of a module not yet fetched settles through a thenable stand-in module. No QuickJS fork.
- **Code follows the `src` rule** (any origin, network safety rules, `script_bytes`), not the same-origin rule for data: another origin's compile errors are hidden from JS, non-JavaScript answers and import attributes are refused.
- **Compiling no longer counts against the per-script and per-callback budgets** (with or without the feature); the load budget still counts it.

Consequences: a page can now run code from any origin through `import`, as it already could through `<script src>`; the scanner is a heuristic, and an import it misses fails; S3 flash is spent only where the feature is on.
