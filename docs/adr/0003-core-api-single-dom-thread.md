# 0003. Core API on a single DOM thread

Status: Proposed (becomes Accepted at the M1 side-by-side review)
Date: 2026-11-27 (revised in M1 slice 1)

## Context
The core must run on a device with one engine thread and no blocking I/O in the render path, and leave room for a JS engine later without an API break. M0 (docs/m0/host-results.md) found:
- Blitz exposes restyle damage (`Node::damage()`), readable only between `resolve_stylist()` and `resolve()`. Relayout side effects (an insertion that grows a grid row) carry no damage.
- `paint_scene`'s offsets only add, so a band is selected by scrolling the viewport to it. Blitz then culls to the band.
- Per-band fixed cost makes full-width band re-raster too slow for H1's ≤100 ms highlight, so damaged bands are also clipped in x.

## Decision
- `Browser<N: Net>` with `new(Config, net)`, `load`, `tick() -> bool`, `is_idle`, `invalidate`, `render(&mut impl DrawTarget<Color = Rgb565>) -> Result<DamageRects, _>` and `render_raw(&mut [u16], stride) -> DamageRects`. The public API has no Blitz, Stylo or http types.
- `Net` is non-blocking: `fetch(Request) -> ReqId`, `poll() -> Option<(ReqId, Result<Response, NetError>)>`, `cancel`. `tick()` drains completions; the main document goes through it too, `data:` URLs are handled in the core. `Request::max_bytes` lets the implementation stop reading early. The same trait will serve JS fetch; WebSocket methods come with JS.
- `Limits` caps: document bytes, DOM nodes (both give a placeholder page), subresource bytes (dropped), image bytes and header-checked image pixels (a grey placeholder image), subresource count.
- Damage = restyle damage of each element (mapped to its inline root when it has no box), plus a diff of every box's absolute visual rect (border box grown by outset shadows and outline) against the previous resolve. A tick that delivers a resource redraws the full screen. `render` re-rasters, per band, one rect spanning the damage in that band, clipped in x and y, and returns the rects written.
- Input (slice 2, built): `touch(TouchEvent::{Down,Move,Up}(Point))`, `text_input(&str)`, `key(Key)`, `back()`, plus read-only node access by handle (`element_by_id`, `tag`, `attr`, `value`, `checked`).
  - The core, not Blitz, recognises tap vs drag. A touch that stays within `Config::tap_slop` (10 px) is a tap: Blitz gets pointer down and up (a finger pointer), hit-tests, sets `:active`/`:hover` on press, and queues the click. Past the slop Blitz gets a pointer cancel (ends `:active`, no click) and the touch is a drag, which the scroll slice consumes. Blitz's own touch panning is never reached, so it cannot scroll behind the engine's back.
  - `EventSink::dispatch(&DomEvent, path: &[NodeHandle]) -> Outcome { default_prevented }` is Blitz's `EventHandler` seen from outside. `path` runs root to target; the sink does its own capture and bubble walk. Blitz runs the default action after the handler, and `default_prevented` cancels it: following links, submitting forms, toggling checkboxes and radios, focusing inputs. A prevented pointer down or up also suppresses the click. Closures are the default sink (`on_event`).
  - `NodeHandle { idx, generation }` splits Blitz's versioned `NodeId` (the field is `generation` because `gen` is reserved in edition 2024). A handle to a removed node does not resolve, even after its slot is reused.
  - Link clicks and form submits reach the core through Blitz's `NavigationProvider`, queued and run after dispatch, through `Net`: GET queries are built by Blitz, POST bodies are urlencoded by the core (`Content-Type: application/x-www-form-urlencoded`). History is a stack of URLs pushed when the new document commits; `back()` re-GETs the previous URL (no page cache, a POST result is not re-posted). `load` clears the history.
  - Damage: a dispatched event marks its target's box when the target is a form control (input can repaint a control, e.g. caret and checkmark, without restyle or resize), radio peers included. Other targets are not marked: a tap on the page itself targets the body and would damage all of it, and their `:active`/`:hover` change is restyle damage. Enter/leave events are skipped because they reach all ancestors. Measured with a fixture link: press and release each re-raster under 10 % of the screen, equal to a full render.
- Still planned, shapes deferred to their slices: `ScriptHost::on_script`, `BlobStore` (added as a defaulted type parameter `S = NoStore`, which is not a break), and the PSRAM strip cache for scrolling.

## Consequences
- JS (v2) plugs in through the sink, script hook and `Net` without breaking the API.
- No locking in the engine; slow rasterization is bounded per band.
- Measured on the dashboard: a class toggle re-rasters 9 % of the screen, a text edit 0.5 %, a list insertion that reflows the page 85 %. The incremental frame equals a full render in all three.
- Peak heap through this API on wasm32 (engine plus 32px bands, framebuffer excluded): dashboard 1.37 MB, article 3.90 MB, links 1.91 MB. The CI `heap-cap` job fails above 12 MB.
- Known limit (Blitz): `submit_form` does nothing for schemes other than http, https, data and mailto, so forms on `file:` pages do not submit; tests use a mock `Net` with `http:` URLs.
- Known limit: `position: fixed` children of the root cancel the viewport scroll, so banding repeats them in every band. None of the corpus uses it; the strip-cache slice has to handle it.
