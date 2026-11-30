# 0011. Script host on the DOM thread

Status: Proposed
Date: 2026-11-30

## Context
J2 gives small scripts (custom dashboard, Tasmota, ESPHome v1, htmx) a DOM and web APIs on QuickJS-ng (ADR 0004), on the single DOM thread of ADR 0003. Event handlers must decide `default_prevented` before Blitz's default action, and DOM reads are synchronous. htmx keeps state in expandos on elements and swaps content every few seconds, so wrapper identity and node lifetime decide whether a 24 h soak leaks. The S3 has about 362 KB of flash left with the engine. The cut (docs/m1/truncate.md) must keep bounding the page when scripts add or reveal content. Design: docs/js/j2-design.md.

## Decision
- **Threading:** JS runs on the DOM thread, entered from `tick()` (scripts, timers, network and stream events, microtasks) and from input dispatch. It is never a task of its own.
  - Each entry has an interrupt budget, and each tick a JS budget.
  - JS never triggers a layout: layout reads return the last layout.
  - Navigation is queued until the entry returns.
  - `Browser::next_wake()` reports the next timer, and `is_idle()` ignores timers and streams.
- **Seam:** the core defines `ScriptHost` and a `Dom` facade over `NodeHandle`, with no Blitz or engine types; `Browser` gets a defaulted parameter `H = NoScripts`.
  - `embedded-browser-js` implements the host. The web-API logic is engine-free Rust, and only a thin glue layer uses rquickjs.
  - `Engine` keeps compile, bytecode and limits.
- **Bindings:**
  - **Wrappers and identity:** one wrapper per node. The identity map holds it strongly while the node is in the document and weakly while it is detached.
  - **Listeners** are stored on the wrapper as JS data, so QuickJS's cycle collector frees them.
  - **Node lifetime:** JS only ever detaches nodes. A sweep after each JS turn frees detached subtrees that no live wrapper reaches.
  - **Mutations** go through Blitz's `DocumentMutator` and the existing restyle, cut and damage path.
- **Scripts:** classic scripts of the kept tree run in tree order, all as deferred, after the first style and cut; then `DOMContentLoaded` and `load`. There are no modules and no `document.write`, and scripts after the cut or a parse stop never run.
- **Memory:**
  - **Reservation:** on script pages the cut reserves a fixed `Limits::js_heap` (1.5 MB on the P4) out of `page_heap`, and `JS_SetMemoryLimit` gets the same value.
  - **Detached nodes** are charged to the page budget, and the host's Rust-side state is bounded by counts.
  - **Out of memory and runaways:** an OOM (a null exception) that a GC cannot relieve, or three interrupts, stops the page's scripts; the page stays static.
  - **Navigation:** a runtime and context per document, dropped when the navigation starts.
- **Network:** fetch and XHR use `Net::fetch` through the cache and cookie layers.
  - `Net` gains defaulted stream methods (`open`, `send`, `close`, `poll_stream`) for EventSource and WebSocket.
  - EventSource parsing and reconnects are host Rust; WebSocket framing stays in the adapter.
  - `Method` gains `Put`, `Delete`, `Patch`, `Head` and `Options`.
- **Bytecode cache:**
  - **Key:** `BlobStore` key `jsbc.<keyed source hash>`.
  - **Entry:** build id plus a SipHash-128 MAC under a per-device secret (`Config::store_secret`, kept in NVS on the boards). With no secret, the cache is off.
  - **Trust:** `Engine::from_bytecode` becomes `unsafe`, and only the verifier calls it.

## Consequences
- No locks and no mirrored DOM. A slow handler delays a frame, bounded by its budget.
- Replacing QuickJS means rewriting the glue, not the web APIs or the facade.
- **Costs on script pages:**
  - they lay out at most 7.5 MB instead of 9;
  - content that scripts reveal past the budget is cut, and does not come back;
  - expandos on a detached node reachable only through an ancestor's wrapper can be lost.
- **Not enforced:** CORS. Cookies go with every matching request (the jar's existing `SameSite` gap).
- **Flash:** an estimated 165–300 KB on the S3; the first chunk measures it. Once J2 lands, the measurement suite (`js-bench`) no longer fits on the S3, and its CI gate moves to the production `js` image.
- **No new crates:** `siphasher` is already locked. The device WebSocket client is ESP-IDF's `esp_websocket_client` (owner question in the design).
