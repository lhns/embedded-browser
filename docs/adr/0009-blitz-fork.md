# 0009. Blitz fork for rendering gaps

Status: Accepted
Date: 2026-11-28

## Context
- The M1 side-by-side (docs/m1/side-by-side.md) found gaps where our render differs from Servo and Chromium: the article infobox's `<caption>` is not rendered, the search box has no placeholder, and a text input without a CSS width is 300px wide.
- All three are in blitz-dom (one also in blitz-paint). ADR 0002 says source changes go into our own forks, with nothing upstream.
- The `linear-gradient(160deg)` gap is not a Blitz bug. Our render matches the spec's colours to within 4 levels (8-bit), the RGB565 half-step, and the visible difference is RGB565 banding of a very low-contrast fade.

## Decision
- **Fork:** `lhns/blitz`, branch `embedded-browser-patches`, based on `1c447cb07a60249eeed942f080e6985224ed61ac`. That is the 0.3.0-beta.6 release commit, from the crates' `.cargo_vcs_info.json`; the fork's package sources are identical to the published crates.
- **Patches:** one commit per fix, pinned at `0abb9289e01712e6044dec49a952f340e6a764ab`.
  - `f83a14a1`: text input placeholders, styled by `::placeholder`, with Chromium's `#757575` as the UA colour. The code is upstream Blitz PR 1815 (open), unchanged.
  - `c45549ea`: table captions. The table's node lays out the wrapper box (captions plus grid), then insets its own box to the grid. Self-contained in blitz-dom; no Taffy fork, since the Taffy PR said to be needed is about scroll overflow.
  - `560997bf`: text inputs are `size` characters wide (default 20, 0.6em each) instead of 300px.
  - `48a3673e`: the placeholder UA colour applies to inputs and textareas only, as the placeholder commit's own test expects.
  - `0abb9289`: forms with a `file:` action submit (GET adds the query, POST navigates without a body), for the simulator's `file:` pages.
- **Wiring:** `[patch.crates-io]` at that revision for every crate we use from the Blitz repo (blitz-dom, blitz-html, blitz-paint, blitz-traits, stylo_taffy, debug_timer). The same entries go in the root `Cargo.toml` and in `boards/p4-function-ev/Cargo.toml`, so host goldens and firmware render the same.
- Nothing goes upstream: no issues, PRs or comments. Commit messages name upstream PRs only in plain text.

## Consequences
- **On a Blitz bump:** start a new branch from the new release commit (from `.cargo_vcs_info.json`) and cherry-pick the patches upstream does not yet cover; check them against the goldens and pin both manifests to the new head. Old branches stay, and are never force-pushed, so pinned revisions of older commits keep building.
- Each patch is a rebase cost. Prefer upstream PRs' code when one exists (as for placeholders), so the conflict is smaller once it lands.
- `[patch]` does not travel with the crate: every workspace that builds the engine must repeat these entries, or it gets stock Blitz (and the engine's fork-dependent tests fail).
- The caption patch has no real wrapper box: the table node's own layout is the table box, and the captions sit outside it (the top ones at negative `y`).

## Amendment, 2026-11-29: text heap and a Parley fork
- **Blitz patches, pin now `256e680400b7bf49b6f4406e2fe6113762be488b`:**
  - `27b09114`: text layouts are shrunk after building and after the final line break (docs/m1/heap.md lever 5).
  - `3a24a393`: list items with the same style and marker share one outside marker layout (lever 6).
  - `256e6804`: paint draws a shared marker as the item being painted (`TextPaintOptions::brush_node`), so its colour, shadows and decorations follow that item after a restyle.
- **Parley fork:** `lhns/parley`, branch `embedded-browser-patches`, on `32a137efbb228ad0b1c6a46b979dfb55d4584eae`, the 0.13.0 release commit (from `.cargo_vcs_info.json`). Pinned at `adf3664abf8ba77c6f33fafd9ca21a086d089329`.
  - `19a5853`: `Layout::shrink_to_fit`, and no glyph slot reserved per character.
  - `adf3664`: depend on the published parlance 0.1.1, as the 0.13.0 release resolves it. The repo's own copy at that commit is not the published code.
- **Wiring:** parley, parley_engine, fontique and parley_data are patched in both manifests, next to the Blitz entries; parley_emoji follows from parley. The Blitz fork patches the same Parley revision in its own workspace, so it builds on its own.
- **Bump rule:** a Parley bump follows the Blitz rule (new branch from the release commit, cherry-pick, re-pin both manifests). The Blitz fork's text-heap commit needs the Parley fork until upstream Parley has a `shrink_to_fit`.

## Amendment, 2026-11-29: chunked parse with a stop
- **Blitz patches, pin now `204f8fc446c144a2da19dc7497fba24401a36a5d`** (blitz-html only, docs/m1/truncate.md):
  - `66e994ed`: `HtmlDocument::from_html_until(html, config, stop)` parses in chunks and calls `stop` after each; on `true` html5ever finishes as if the document ended there, so the tree is valid and the `<style>` and `<link>` already seen stay.
  - `e3e93985`: CSS rule and stylesheet link counts in the progress.
  - `d72c2be9`: chunks bounded to 8 KB.
  - `68375c3e`, `6744bcbb`: count text past 16 KB in one text node.
  - `204f8fc4`: fix a text-merge regression from `6744bcbb`.
- **Wiring:** the pin is the same in the root manifest, `boards/p4-function-ev` and `boards/s3-qemu-browser`.
- **Why:** the engine cuts a page short at an estimated heap budget (`Limits::page_heap`) instead of rejecting it or running out of heap. Every parse now goes through the chunked code, and the goldens are unchanged.

## Amendment, 2026-11-29: boxes in the parse progress
- **Blitz patch, pin now `6ab4e72bc900f344dcbc9a6a495f8f0806121aec`** (blitz-html only, docs/m1/truncate.md "Refit"):
  - `6ab4e72b`: `ParseProgress::boxes` counts elements that make a box of their own under the UA sheet (all but inline text markup and head content), and the stop is checked every 0.5-1 KB instead of 4-8 KB.
- **Wiring:** the same pin in the root manifest, `boards/p4-function-ev` and `boards/s3-qemu-browser`.
- **Why:** the ledger under-charged pages of many tiny blocks (`<p>n</p>`); a per-box weight bounds them without charging every inline node as a block. With 4 KB chunks, `<p>x<p>x` markup overshot the budget by about 1000 boxes per check.

## Amendment, 2026-12-01: glyph-run cull for band rasters
- **Blitz patch, pin now `9dceac35b00b1a72ec265ff16edd2b25fad90bc2`** (blitz-paint only; branch `raster-cull`, one commit on `embedded-browser-patches`, which can fast-forward to it):
  - `9dceac35`: `stroke_text` skips a glyph run when a conservative ink box (the font's head-table glyph box around every glyph origin, plus a quarter em and 2 px for hinting, emboldening and anti-aliasing, widened by the synthetic skew) cannot reach the canvas. Shadows and decorations are still drawn. Variable instances and fonts with bitmap, colour or SVG glyphs are never culled.
- **Wiring:** the same pin in the root manifest, `boards/p4-function-ev` and `boards/s3-qemu-browser`.
- **Why:** each 32-row band drew every glyph of every paragraph it crossed (docs/m1/p4-speed-estimate.md, "Raster speed"). Glyphs that cannot reach the canvas add no ink, so output is unchanged: the goldens and an exact frame dump of the corpus match bit for bit.
- **Assumptions of the cull:**
  - No filter spreads ink into the canvas from outside. Our `anyrender_vello_cpu` is built without its `filters` feature, so CSS `filter` is not drawn at all; a backend that draws `blur` or `drop-shadow` would need the cull off under filter layers.
  - The font's head-table box bounds its outlines, as the OpenType spec requires. A page-supplied font that lies about it could lose ink outside a band.
- **Not pinned at first:** branch `raster-shadow-hole-experiment` draws blurred unclipped shadows around a whole-pixel hole under the box's opaque background. It moves rare pixels by one RGB565 step, so it waited for an owner decision (pinned in the next amendment).

## Amendment, 2026-12-01: shadow hole under opaque boxes
- **Blitz patch, pin now `97958da9e7f9eb4ea0d1c731acd546577824a98b`** (blitz-paint only; branch `raster-shadow-hole`, on `raster-cull`):
  - `97958da9`: an unclipped outer shadow with a blur, under a box whose opaque background covers its border box, is drawn inside four non-overlapping whole-pixel clip rects around a hole. The hole is the border box inset by its largest corner radius and a pixel, rounded inward to whole pixels, so the background covers it fully. Only for transforms that scale and translate.
- **Wiring:** the same pin in the root manifest, `boards/p4-function-ev` and `boards/s3-qemu-browser`.
- **Why:** on the CPU rasterizer the blur was evaluated under the whole box and then covered (the dashboard's largest raster cost, docs/m1/p4-speed-estimate.md, "Raster speed").
- **Not bit-exact, owner decision 2026-12-01:** vello_cpu's blurred-rect painter accumulates its position from each span's start, so a clip seam can move a pixel by one RGB565 step. Found on 3 of 1.8 M pixels of a synthetic shadow page; the corpus goldens, host and S3 QEMU, are unchanged.

## Amendment, 2026-12-01: the shadow hole becomes a cross
- **Blitz patch, pin now `c8f0e2a2bd9edab1a79c60dce62a929be29b1fa6`** (blitz-paint only; branch `raster-shadow-cross`, on `embedded-browser-patches`):
  - `c8f0e2a2`: the area under an opaque box where its blurred shadow is skipped is two whole-pixel rects, the border box inset by its largest corner radius across one axis and by a pixel along the other. The shadow is drawn in the eight clip rects around them. Only the four corner squares stay under the blur.
- **Wiring:** the same pin in the root manifest, `boards/p4-function-ev` and `boards/s3-qemu-browser`.
- **Why:** the single hole left a rim as wide as the corner radius under the blur on every edge. Host scalar counts: dashboard frame −10 %, card press −25 %, effects transition frame −34 % (docs/m1/p4-speed-estimate.md, "Effects").
- **Tier:** invisible (ADR 0015), like the hole: the same one-step seam caveat. Its step and pixel counts against the exact path are in the speed doc.

## Amendment, 2026-12-02: natural size and decoded pixels
- **Blitz patch, pin now `a4e354c7c0377d35a42cb44c05fc3096e8423669`** (blitz-dom, blitz-paint, blitz-traits; branch `image-natural-size`, two commits on `raster-shadow-cross`):
  - `b4c62c9c`: `RasterImageData` carries `natural_width`/`natural_height` apart from the pixel size. Layout's intrinsic size, `object-fit` and background sizing use the natural size; paint scales the pixels to it. `NetHandler` gains a defaulted `pixels(url, natural, size, rgba)`, which the image handler takes; `Resource::Image` carries a `RasterImageData`.
  - `a4e354c7`: `ImageData::Raster` is boxed. `ImageData` sits inline in every element's background and mask layer list, so the larger `RasterImageData` cost every styled element 8 B (+216 KB on heap-cap-pseudo); boxed, it costs less than before (-0.55 MB there).
- **Wiring:** the same pin in the root manifest, `boards/p4-function-ev` and `boards/s3-qemu-browser`.
- **Why:** the core decodes JPEGs itself with jpeg-decoder (ADR 0014, docs/m1/streaming-and-images.md chunk B1a) and hands Blitz the pixels; the scaled decode (B1b) will hand fewer pixels than the image's size without changing the layout. Images Blitz decodes itself (PNG, GIF) keep both sizes equal, so their output is unchanged.

## Amendment, 2026-12-02: a jpeg-decoder fork
- **Fork:** `lhns/jpeg-decoder`, branch `embedded-browser-patches`, on `eb2d7c0f6a2d0298aba7a7f8b9ca1440353e8f8c`, the 0.3.2 release commit (from `.cargo_vcs_info.json`; the sources match the published crate). Pinned at `350b91604bf3e2b9c256fdb12b465484762ce112`.
  - `350b9160`: `Decoder::decode` always takes the immediate worker. Upstream starts one `std::thread` per component above 128 x 128 output pixels on every non-wasm target, with no switch (rayon off).
- **Wiring:** `jpeg-decoder` is patched at that revision in the root manifest, `boards/p4-function-ev` and `boards/s3-qemu-browser` (`scripts/check-pins.py` checks it with the other root patches).
- **Why:** the core decodes JPEGs itself (ADR 0014) and stays thread-free (owner decision, docs/m1/streaming-and-images.md); on ESP-IDF each worker thread would take a pthread stack, and the wasm heap gate measured only the inline path. Test `jpegs_decode_on_the_calling_thread` (Linux) fails if a decode starts worker threads.
- **Bump rule:** as for Blitz: a new branch from the new release commit, cherry-pick, re-pin all three manifests.

## Amendment, 2026-12-03: QuickJS-ng and rquickjs forks
- **Forks:**
  - `lhns/quickjs-ng`, branch `embedded-browser-patches`, on `0fdea21ff1090084e91dad812b343d92e79ba9d9`: the `quickjs` submodule commit of rquickjs 0.14.0 (QuickJS-ng 0.16.2 plus 26 commits). Its C files match the published rquickjs-sys 0.14.0 byte for byte.
    - `bf2a3b7e`: lazy function bodies, all under `#ifdef QJS_LAZY_FUNCTIONS` (ADR 0018), with two test-only switches (`QJS_LAZY_FORCE`, `QJS_LAZY_STRESS`).
    - `e5c1e8f9`: a body is read in its function's realm; template objects read from bytecode keep a fixed `length` (both found by test262 in the forced build).
    - `5cb98d79`: a function being written is pinned against eviction (only the stress build evicts inside a GC), and the `test262` gitlink that `bf2a3b7e` dropped is back.
  - `lhns/rquickjs`, branch `embedded-browser-patches`, on `d7ef5eeae702fea24c03643064de454f1c1dd4b0`, the 0.14.0 release commit (from rquickjs-sys's `.cargo_vcs_info.json`). Pinned at `1029d6301ef673f113f5a7ba5914a1da8e16062a`.
    - `8b3a4f1e`: the `quickjs` submodule points at `lhns/quickjs-ng`; rquickjs-sys gains a `lazy-functions` feature that defines `QJS_LAZY_FUNCTIONS`.
    - `ead46976`: the submodule at `e5c1e8f9`.
    - `1029d630`: the submodule at `5cb98d79`.
- **Wiring:** `rquickjs-sys` is patched at that revision in the root manifest, `boards/p4-function-ev` and `boards/s3-qemu-browser` (`scripts/check-pins.py`). rquickjs and rquickjs-core stay the published crates. `embedded-browser-js` depends on rquickjs-sys directly only to turn the feature on (`js-lazy-functions`).
- **Why:** a `[patch]` cannot change C that a crate vendors, so the C fork needs the -sys crate forked as well.
- **Without the feature the C is stock QuickJS-ng,** so builds that leave it off run the same engine as before.
- **Bump rule:** on an rquickjs bump, new branches from its release commit and from its `quickjs` submodule commit, cherry-pick, re-pin all three manifests.

## Amendment, 2026-12-03 (second): lazy bodies read from the store
- **`lhns/quickjs-ng`**, branch `embedded-browser-patches`:
  - `8fad0228`: split function records. A function is a header (with its body's offset and length) where its parent's constant pool holds it, and a body laid out depth first after the top-level function's, holding only its nested functions' headers; a lazy load reads exactly its own body (before: its whole record, nested records included). `JS_ReadObjectLazy` needs only the blob's head (`JSLazySource.head_len`, set for the compile hook) and reads the rest through the source; lazy blobs carry no checksum (their store checks integrity). A module is written with its record and read back as a new module def that replaces the parsed one, so a store can serve it whole; a module read from bytecode resolves its imports after the whole record is read (a cycle resolves the importer by name). All under `#ifdef QJS_LAZY_FUNCTIONS`.
  - `2abc695b`: a lazy module record keeps its imports' attributes (`with { type: ... }`), which plain bytecode does not write (found by test262 in the forced build).
- **`lhns/rquickjs`**, branch `embedded-browser-patches`:
  - `b4db6d9a`: the submodule at `8fad0228`; rquickjs-sys declares `links = "quickjs"` and exports `source_hash` (the C sources, defines and target), which `embedded-browser-js` builds into its stored bytecode's build id.
  - `1d9f7b39`: the submodule at `2abc695b`.
- **Pin:** `1d9f7b39997e25260ca4ff29acb040510fb1d9ad` in the root manifest and both boards. No upstream contact.
- **Why:** docs/js/j2-design.md section 21.

## Amendment, 2026-12-03 (third): modules read from the store, after review
- **`lhns/quickjs-ng` `66ecf41f`** (branch `embedded-browser-patches`, under `QJS_LAZY_FUNCTIONS`):
  - a module is flagged while its bytecode is read, and `js_free_modules()` skips it: a nested resolve that failed (out of memory) freed the half-read importer, which the read then wrote into or freed again;
  - once its imports resolve, other modules may hold it by name, so a failure marks it failed (resolved, evaluated with the exception) instead of freeing it;
  - `JS_ResolveModuleLazy()`: resolves without the global free of unresolved modules, and marks the module (and any left resolved with an import missing) failed;
  - a nested body that lies in the buffer being read is read from it, not through the store.
- **`lhns/rquickjs` `932e6e1c`:** the submodule at `66ecf41f`.
- **Pin:** `932e6e1c294aa07cd34851305b5cf88d028ab9b9` in the root manifest and every board manifest (`scripts/check-pins.py`). No upstream contact.

## Amendment, 2026-12-03: password masking
- **Parley fork:** branch `text-mask`, one commit on `adf3664` (`embedded-browser-patches` can fast-forward to it). Pinned at `d65fb091e4dd0617bb83b49eea371a6b3547fe83`.
  - `d65fb091`: `PlainEditor::set_mask(Option<char>)`. The buffer, the layout and the selection hold one mask character per character, so caret, selection, hit-testing and the IME preedit follow what is drawn. A shadow `String` holds the real text and every buffer edit goes through one `splice`, which edits both. `text()` and `raw_text()` return the real text, `selected_text()` returns `None` (no copy or cut of a password), and `Debug` prints the real text nowhere.
- **Blitz patch, pin before Shadow DOM `76c534f58fb5a5f2f70aaa68c71f43613fbd9d7c`** (blitz-dom; branch `password-mask`, one commit on `image-natural-size`):
  - `76c534f5`: `create_text_editor` sets the mask (U+2022) for a single-line `input type=password` and clears it for any other type, so a "show password" toggle works both ways. The Blitz fork's own Parley pin moves to `d65fb091`.
- **Wiring:** the Blitz pin and the Parley pin in the root manifest and every board manifest (`scripts/check-pins.py`).
- **Why:** every site's `type=password` field drew its text in clear (a defect). Masking in the editor, not in paint, keeps one text model: form submission, `change` events and the core's value reads (`editor.text()`) are unchanged and see the real value.
- **Bump rule:** as for Blitz and Parley above; the Parley commit touches only `editing/editor.rs`.

## Amendment, 2026-12-03: path-only inline SVG
- **Blitz patch, pin now `619cb574011cb4af3b0f24963f4b7102fbfcef58`** (blitz-dom, blitz-paint; branch `svg-path`, one commit on `password-mask`):
  - `619cb574`: feature `svg-path` (in both crates). An inline `<svg>` whose content is only `<path>`, untransformed `<g>`, `<title>` and `<desc>` is a replaced element (`SpecialElementData::SvgPath`): `d` parsed with `kurbo::BezPath::from_svg` at box construction, intrinsic size from `width`/`height`/`viewBox`, and paint fills each path in the viewBox-to-content-box transform with its `fill-rule`. Fill comes from the `style` attribute, then the `fill` attribute, inherited from `<g>` and `<svg>`; `currentColor` resolves to the path's CSS `color` at paint time; `fill-opacity` and `opacity` multiply into the alpha. Anything else that changes the rendering (other elements, `transform`, a stroke, `url()` fills, clips, masks, filters, `preserveAspectRatio` with `slice`) leaves the box blank, with a one-time `tracing` debug log. Not detected: `display`/`visibility` attributes, CSS `visibility` and stylesheet `opacity` on paths (drawn as if unset). `svg` takes precedence when both features are on.
- **Deviations, owner decision (docs/m1/svg-icons.md):** a path with no `fill` anywhere takes the CSS `color` instead of black, since icon sets and Home Assistant set `fill: currentColor` in stylesheets, which Stylo's servo build cannot express. `opacity` on a `<g>` or the `<svg>` multiplies into each path instead of compositing the group, which differs only where its paths overlap.
- **Wiring:** the same pin in the root manifest and every board manifest (`scripts/check-pins.py`). `embedded-browser/svg-path` turns it on; the engine's firmware boards (`p4-function-ev-real`, `p4-qemu-browser`, `s3-real`, `s3-qemu-browser`) enable it.
- **Why:** Blitz's own `svg` (usvg) costs about 870 KB of flash on the P4; this draws the same MDI-style icons for a few KB.
- **Bump rule:** as for Blitz above. The commit adds one module (`node/svg_path.rs`) and small hooks in construction, layout, damage and paint, independent of the shadow DOM work on the same base.

## Amendment, 2026-12-03: Shadow DOM
- **Blitz patch, pin now `4b3a1201b092117cf38b230cc1ab0e251a3984aa`** (blitz-dom; branch `shadow-dom-svg`: branch `shadow-dom`, six commits on `password-mask` (`76c534f5`), merged with `svg-path` (`619cb574`, above)):
  - `9e9d5962`: Shadow DOM behind the feature (roots, slots, scoped styles, constructable sheets, `:defined`, `:state()`).
  - `23bcea9e`: styles dropped outside the flat tree; flat-tree walks.
  - `7a381071`: `slotted_nodes`, freed ids, `<link>` and `:host-context`.
  - `be4697a5`: `:host-context` ancestors through a hidden state.
  - `95088cd8`: nodes leaving the flat tree lose their boxes; document id lookup never returns shadow nodes.
  - `6525626d`: dropping a host with slotted children no longer panics (damage walk past a removed ancestor).
  - `4b3a1201`: the merge with `svg-path`; the two touch separate code, and its shadow-root test lays the `<svg>` out as a block so it needs no fonts.
  - All of it is behind `blitz-dom/shadow-dom`, off by default, so builds without the feature are unchanged.
- **Wiring:** the same Blitz pin in the root manifest and every board manifest (`scripts/check-pins.py`).
- **Why:** ADR 0020.
- **Bump rule:** as for Blitz above.

## Amendment, 2026-12-04: Shadow DOM review fixes
- **Blitz patch, pin now `8e7c0e3f121d8e987b0a4f006bae9b1e065a0858`** (blitz-dom; branch `shadow-dom-review`, one commit on `shadow-dom-svg` (`4b3a1201`), from PR #101's review):
  - ids leave the document's id map whenever a node leaves the document, also into a detached host's shadow tree; the document lookup skips freed nodes (a page could make it index a freed node and panic);
  - the `:host-context()` registry is per document (shared with its stylesheet loads, dropped with them), at most 256 arguments of at most 1024 bytes, and reports its bytes for the ledger (it was process-wide and never shrank);
  - the distinct sheet lists of shadow roots (each its own `CascadeData`) are counted (`shadow_cascade_stats`), and a new list past the embedder's limit (`set_shadow_cascade_limit`) leaves its root without sheets; `shadow_cascade_cost_of_adoption` and `shadow_cascade_uses_of_sheet` let the core charge and refuse first;
  - a slot moved between two roots before a flush keeps its new assignment; the slot change list and the dirty hosts are ordered sets that forget freed nodes, the change list at most 1024;
  - `adoptedStyleSheets` lists are deduplicated and at most 1024 long.
  - All of it is behind `blitz-dom/shadow-dom`, off by default.
- **Wiring:** the same Blitz pin in the root manifest and every board manifest (`scripts/check-pins.py`).
- **Why:** ADR 0020; the review of PR #101 (docs/js/shadow-dom.md).
- **Bump rule:** as for Blitz above.

## Amendment, 2026-12-04: code census
- **`lhns/quickjs-ng` `4e9bf707`** (branch `code-census`, three commits on `15fa0d8`, under `QJS_CODE_CENSUS`, off by default):
  - `JS_ComputeCodeCensus()`: function headers, closure variables, resident variable definitions, constant-pool slots and strings (also those of tagged templates' string arrays), resident bytecode, line tables and source, the lazy blobs' atom tables, and the atoms split into those code refers to and the others;
  - a counter of resident lazy body bytes with a high-water mark (updated at body read, eviction and free), and `JS_CodeBodyBytesPtr()` so a tool can read it at an instant of its own.
  - With the define off nothing is compiled in.
- **`lhns/rquickjs` `5f30d623`** (branch `code-census`): `rquickjs-sys` feature `code-census`, and the submodule at `4e9bf707`.
- **Pin:** `5f30d62325ba1b2586b3d6ab99b781a881f94f49` in the root manifest and every board manifest (`scripts/check-pins.py`). No upstream contact. Only `embedded-browser-js/js-code-census` (measurement) turns the define on.
- **Why:** docs/js/flash-code.md chunk 0 replaces its derived numbers with measured ones (docs/js/ha-fit.md, "Code census").

## Amendment, 2026-12-04: pins decide eviction
- **`lhns/quickjs-ng` `ec2e8d6a`** (branch `evict-suspendable`, one commit on `code-census` `4e9bf707`, under `QJS_LAZY_FUNCTIONS`): every frame of a function, running or suspended (generators, async functions, async generators), and the writer pin its body (`js_function_pin`/`js_function_unpin`, a saturating 16-bit count in the header's padding); `JS_EvictFunctionBodies` drops exactly the bodies with no pin, so async bodies with no frame left are evicted too. A suspended frame holds a marked reference to its bytecode for the unpin. `QJS_LAZY_STRESS` asserts at each pass that every reachable frame holds a pin; `lazy-pin-test.c` is the targeted test (ADR 0018, amendment 2026-12-04).
- **`lhns/rquickjs` `7a2657c3`** (branch `evict-suspendable`): the submodule at `ec2e8d6a`.
- **Pin:** `7a2657c35b69e337557949d62771d5faeabc2d5e` in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). No upstream contact.
- **Why:** docs/js/code-to-store.md item 4a: async and generator bodies stayed resident for good.

## Amendment, 2026-12-04: a template's raw strings share its cooked strings
- **`lhns/quickjs-ng` `37e456b8`** (branch `template-raw-share-2`: the commit `37e456b8` on `4e9bf707`, merged with `embedded-browser-patches` at `ec2e8d6a` as `f81c8924`): `template_share_raw()` makes an element of a template object's `raw` array a reference to the cooked string when the two are equal (`js_string_eq`), and frees the raw copy. It runs where the object is built, at the end of `js_parse_template`, and where the bytecode reader builds it (`JS_ReadArray`, which also serves lazy bodies, ADR 0018, and the store's records). It edits the property slots, so the frozen arrays stay frozen. An element whose raw and cooked strings differ (an escape sequence) keeps both. Nothing is written differently: the bytecode format and the store's records are unchanged.
- **`lhns/rquickjs` `8ffbbfa5`** (branch `template-raw-share-2`, `template-raw-share` merged with `embedded-browser-patches` at `7a2657c3`): the submodule at `f81c8924`.
- **Pin:** `8ffbbfa5f7dd74dba93061ed12e9a1aa1b78fe1c` in the root manifest and every board manifest (`scripts/check-pins.py`). No upstream contact.
- **Always on:** not behind a define, because it changes no behaviour and costs one string compare per template element; so "without the feature the C is stock QuickJS-ng" now has this one exception (also on the S3, which keeps lazy bodies off).
- **Why:** 1 511 of 1 513 raw strings in HA's pools equal their cooked string (docs/js/code-to-store.md, item 2a); measured in docs/js/ha-fit.md, "Raw strings shared with the cooked ones".

## Amendment, 2026-12-04: Shadow DOM's cost on pages without shadow roots
- **Blitz patch, pin now `2458c361343dd0d56f542501db2b986b22555096`** (blitz-dom; branch `shadow-dom-perf`, one commit on `shadow-dom-review` (`8e7c0e3f`)):
  - the Stylo hooks Shadow DOM implements (flat-tree parent, `as_element`, `containing_shadow`, the traversal iterator) keep a one-branch fast path inline and move the shadow walk out of line, and the hottest are `inline(always)`: at the P4's `opt-level = "s"` they had grown past the inliner;
  - `has_part_attr`/`exports_any_part` skip their attribute scan while the document has no shadow root;
  - `has_shadow_roots()` is public, and `has_shadow_state()` (sticky once any node had shadow state, a custom state included) lets the core's ledger walks skip their per-node shadow checks.
  - All of it is behind `blitz-dom/shadow-dom`.
- **Wiring:** the same Blitz pin in the root manifest and every board manifest (`scripts/check-pins.py`).
- **Why:** with `js-shadow-dom` on, the P4 speed suite styled pages without a shadow root 6-14 % slower and cut them 26-41 % slower (PR #121). A feature should not slow pages that do not use it.
- **Result (P4 QEMU instructions vs main):** cut back at parity; style +1-9 % (was +6-14 %, textpage worst); parse +2-3 % (unchanged). The rest is per-node checks that Stylo's sharing cache and Blitz's mutation walks make on every element (a pointer chase to the tree's root count); removing it needs a per-node flag or changes in Stylo.
- **Bump rule:** as for Blitz above.

## Amendment, 2026-12-04: a function is a stub plus a record
- **`lhns/quickjs-ng` `ce49b216`** (branch `function-record`, three commits on `f81c8924`, under `QJS_LAZY_FUNCTIONS`): the `JSFunctionBytecode` is a stub (56 B on 32-bit, closure variables inline after it) and a `JSFunctionRecord` behind `b->rec` that holds the code, variables, counts, position, line table and source; for a sized record one block, given back whole at eviction. The lazy format is format 2: the header keeps what the stub holds, the body starts with every count and length, and each constant-pool entry has its own length; a header byte holds what those lengths add, so `min_size` keeps reading the same functions with their parent. The reader checks the pool count, and each atom operand's position, against the record. `lazy-record-test.c` is the targeted test (ADR 0025, chunk 1).
- **`lhns/rquickjs` `38985639`** (branch `function-record`, three commits on `8ffbbfa5`): the submodule at `ce49b216`.
- **Pin:** `38985639358925036f9d9193bdefedd9e49ac60f` in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). No upstream contact.
- **Why:** docs/js/code-to-store.md chunk 1, measured there ("Chunk 1, built and measured").

## Amendment, 2026-12-05: atoms in the record, behind a define
- **`lhns/quickjs-ng` `472b9151`** (branch `function-record-3`, three commits on `ce49b216`): under `QJS_LAZY_RECORD_ATOMS` (needs `QJS_LAZY_FUNCTIONS`, off by default) each body of a lazy blob starts with its own atom table and the blob keeps none, so an atom lives only while a stub or a loaded body holds it; `BC_VERSION_LAZY` differs with the define. `lazy-record-test.c` checks that names only an evicted body uses go with it (ADR 0025, chunk 3). The second commit interns an 8-bit atom table entry from the read buffer and allocates a string only for a new atom (`__JS_NewAtom8`, the insert half of `__JS_NewAtom` split out as `__JS_NewAtomHashed`); it applies without the define too, to the head's table. The third makes that path throw out of memory as `JS_ReadString` did, and has the body writer refuse a non-constant symbol atom.
- **`lhns/rquickjs` `6bd83fdb`** (branch `function-record-3`, three commits on `38985639`): the submodule at `472b9151` and the sys feature `lazy-record-atoms`, which sets the define.
- **Pin:** `6bd83fdb8b2aaca45a9c468e4dfb59faec3f995f` in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). No upstream contact.
- **Why:** docs/js/code-to-store.md chunk 3, measured there ("Chunk 3, built and measured"): the flag stays off.

## Amendment, 2026-12-07: a slice atom frees its parent
- **`lhns/quickjs-ng` `83c2b651`** (branch `slice-atom-leak`, one commit on `472b9151`): `JS_FreeAtomStruct` releases what a slice or indirect string points to, as freeing any other string does. `__JS_NewAtom` keeps the string it is given, so a slice over 1 KiB used as a property key became the atom and leaked its parent when the atom was freed. Upstream QuickJS-ng has the same code. `api-test.c` `slice_string_atom` counts live allocations and failed before the fix.
- **`lhns/rquickjs` `446f7e2f`** (branch `slice-atom-leak`, one commit on `6bd83fdb`): the submodule at `83c2b651`.
- **Pin:** `446f7e2f8e6bc6e3f6f47f8ce39cb74577337274` in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). No upstream contact.

## Amendment, 2026-12-07: JSON strings sized when they are made
- **`lhns/quickjs-ng` `0811630`** (branch `json-string-size`, one commit on `83c2b651`):
  - `json_parse_string` makes a string of printable ASCII without escapes from its source span at its length.
  - Any other string gets a `StringBuffer` of its source length, which bounds its characters, instead of a fixed 48.
  - Before, every JSON string and key kept a 72-byte block whatever its length, because the compact arena never moves a shrinking block to a smaller class.
  - Contents and errors are unchanged. `json-string-test.c` counts the bytes per parsed string (96 before, 48 after on x86-64) and checks escapes, non-ASCII, empty and malformed strings.
- **`lhns/rquickjs` `8f5e719a`** (branch `json-string-size`, one commit on `446f7e2f`): the submodule at `0811630`.
- **Pin:** `8f5e719afd574ffc0011831adebe35a638a1d435` in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). No upstream contact.
- **Always on:** not behind a define, because it changes no behaviour and allocates less.
- **Why:** docs/js/runtime-strings.md, design 1; measured there ("Design 1, built and measured").

## Amendment, 2026-12-07: objects 40 bytes on 32-bit
- **`lhns/quickjs-ng` `ff4c6a1`** (branch `runtime-objects`, one commit on `0811630`):
  - With 32-bit NaN boxing, `JSObject.u.object_data` (the value of a Date, Number, String, Boolean, Symbol, BigInt or Error object) is stored as two `uint32_t` and read and written through `js_object_data()` / `js_object_data_set()`.
  - The union is then 4-aligned and 12 bytes, so an object is 40 bytes instead of 48 where `uint64_t` is 8-aligned (wasm32, riscv32: the P4 and the yardstick). i686 already had 40; 64-bit builds are unchanged.
  - A `static_assert` holds the 40 bytes on 32-bit compact-arena builds, so the P4's cross build checks it. `object-size-test.c` checks the block of an object (48 before, 40 after on wasm32) and every class that keeps a value in the object.
- **`lhns/rquickjs` `879354e`** (branch `runtime-objects`, one commit on `8f5e719a`): the submodule at `ff4c6a1`.
- **Pin:** `879354e35820600fa8bed89196ca28773d95d713` in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). No upstream contact.
- **Always on:** not behind a define; the bytes were padding, and no behaviour changes.
- **Why:** docs/js/runtime-objects.md, design 1.

## Amendment, 2026-12-07: the memory report counts closure variables and Map/Set records
- **`lhns/quickjs-ng` `b02b55b`** (branch `memory-usage-complete`, one commit on `ff4c6a1`):
  - `JS_ComputeMemoryUsage` counts each var ref once from the GC list and each closure's var_refs array, in `js_func_size`. Before, it added them and then overwrote `js_func_size` with the bytecode sum.
  - It counts Map/Set/WeakMap/WeakSet state, hash table and records (and the strings they hold) in `memory_used_size`. Before, each counted as a block of no size.
  - `JS_ComputeMemoryUsageDetail` returns those parts apart. `JSMemoryUsage` keeps its layout, because rquickjs-sys bundles bindings per target.
  - `memory-usage-test.c` fails on the old code (closures' variables missing from `js_func_size`) and checks the detail.
- **`lhns/rquickjs` `7ad4f45`** (branch `memory-usage-complete`, one commit on `879354e`): the submodule at `b02b55b`.
- **Pin:** `7ad4f45526d17becd70d40e3e4a9fc9d327f6371` in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). No upstream contact.
- **Always on:** it only changes what the report counts; nothing is allocated differently.
- **Why:** docs/js/runtime-objects.md, owner decision 4; the host's memory report (`memory_report`, ha-fit's census line) prints the two categories.

## Amendment, 2026-12-07: a constructed sheet's rules read back from the engine
- **Blitz patch, pin now `1133a8343db042bf3a540aa5b25e507138583990`** (blitz-dom; branch `host-string-copies`, one commit on `2458c361`): `BaseDocument::sheet_rule_texts(id)` serializes the top-level rules of a constructed sheet from the parsed Stylo sheet (`cssRules[i].cssText`). Behind `blitz-dom/shadow-dom`. `shadow::tests::a_sheet_gives_its_rules_back_serialized` checks that an unparsable rule is dropped, that the serialized text parses to the same rules, and that a released sheet gives none.
- **Wiring:** the same Blitz pin in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). The core's `DomApi::sheet_rules` forwards it; with `js-shadow-dom` the host keeps no copy of a sheet's text and reads `cssRules`, `insertRule` and `deleteRule` through it.
- **Behaviour:** `cssText` is the serialized form, as in browsers (`p { color: red; }`), and rules the engine cannot parse are not in `cssRules`. The shim (`js-shadow-shim` without `js-shadow-dom`) is unchanged.
- **Why:** the host kept one JS string per rule beside the engine's parsed sheet, 0.12 MB on Home Assistant (docs/js/runtime-strings.md, design 3; measured there).

## Amendment, 2026-12-08: objects without properties hold no property array
- **`lhns/quickjs-ng` `4602c98`** (branch `empty-props`, two commits on `b02b55b`):
  - `JS_NewObjectFromShape` allocates the property array only for a shape with properties, for arrays (whose `length` it writes at once) and for errors (their message is defined at once; allocating it then would lose the message of an out-of-memory error). Otherwise `prop` is NULL.
  - `add_property` allocates it with the first property, at the shape's `prop_size`, as creation did before. The capacity still comes from the shape, and the growth sequence is unchanged.
  - The C function case no longer writes a slot past the object's properties.
  - Everything else that reads `prop` loops over `prop_count` (0 here); freeing NULL is a no-op; `JS_ComputeMemoryUsage` already checked for NULL.
  - `empty-props-test.c` fails on the old code (two slots per empty object) and runs the paths that give such an object its first properties.
- **`lhns/rquickjs` `c660791`** (branch `empty-props`, two commits on `7ad4f45`): the submodule at `4602c98`.
- **Pin:** `c660791f54621451878b5fa1c4e24793e18ccf2c` in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). No upstream contact.
- **Always on:** no behaviour change, and it avoids an allocation.
- **Why:** docs/js/runtime-objects.md, design 2's first half (owner's choice, 2026-12-08).

## Amendment, 2026-12-08: objects the engine makes are whole or not made on out of memory
- **`lhns/quickjs-ng` `5860c7b`** (branch `oom-checked-props`, three commits on `4602c98`: the change, a test fix, and the fixes from the change's independent review):
  - Property definitions on objects the engine has just made now check their result, free what was made and return the exception. Before, out of memory could leave half-built objects with no error:
    - functions: name and length for every kind of function, the closure's `prototype`, a class constructor's length, `bind`'s length and name;
    - for-in iterators;
    - property descriptors, `Proxy.revocable` results, String objects, RegExp subclass instances, the module namespace tag and the JSON property list;
    - error fields: `message`, `cause`, `errors`, `error` and `suppressed`.
  - `js_function_set_properties` returns an int. Function-list items report their failure, which `JS_SetPropertyFunctionList` already propagated.
  - A lazily made property (autoinit) stays lazy when making it fails. Before, it became `undefined` for good, so one failed first access lost a function's `prototype`, or a global such as `Math`, for the rest of the page. The same holds for a failure other than memory, such as a module namespace error or an interrupted builtin: the property now throws on every access, where before it threw once and then read as `undefined`.
  - From the independent review of the change:
    - `JSON.stringify` defines its property list and its stack at the end instead of setting or pushing. A read-only index or a setter on `Array.prototype` made `JSON.stringify({a: 1}, ['a'])` throw, with or without memory pressure.
    - In a set, a lazy property on the prototype chain that cannot be made now frees the value, as the own-property case does.
    - A builtin made from bytecode on first access (`Array.fromAsync`, `Iterator.zip`, `Iterator.zipKeyed`) frees its arguments on every failure. An argument that could not be made now fails the builtin, instead of being passed in as an exception and cached inside a half-made builtin.
    - `oom-props-test` is built by CMake and checked by `make jscheck`.
  - Still best effort, by choice: the message and stack of an error that is itself reporting a failure (failing there would recurse), and context set-up.
  - `oom-props-test.c` runs 16 cases under a stepped memory limit; each must throw or come back whole. It fails on the old code and passes after.
- **`lhns/rquickjs` `be9b1df`** (branch `oom-checked-props`, three commits on `c660791`): the submodule at `5860c7b`.
- **Pin:** `be9b1df5d876ce9af9b1e88009ed2629c6e33b47` in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). No upstream contact.
- **Always on:** it changes behaviour only when memory runs out.
- **Why:** docs/js/runtime-objects.md (owner's choice after the review of #147).

## Amendment, 2026-12-07: values equal to a string atom share its string
- **`lhns/quickjs-ng` `d0885f5`** (branch `string-atom-reuse`: the commit `bfaaedc` on `0811630` and the test commit `4b3bf47`, merged with `embedded-browser-patches` at `5860c7b`):
  - A JSON string of printable ASCII without escapes, and a plain-ASCII string from `JS_NewStringLen`, of at most 32 characters, is the string of an equal string atom when one exists (`js_find_atom_string8`), not a copy.
  - The lookup never makes an atom. The value's reference keeps the atom, which is freed with its last reference, as for `JS_AtomToString`'s results already. `JS_NewAtomLen` does not look up twice.
  - In-place concatenation no longer appends to an atom's string that a value holds alone. The atom's contents would stop matching its hash, and an equal string would then find another atom. Stock QuickJS-ng has this already through `Object.keys`.
  - `string-atom-test.c` checks the bytes per shared string (48 before, 0 after on x86-64), that the atom lives exactly as long as its last reference, use as a property key, symbols, slices and held values over an atom's string, and the concatenation case (it failed before for both). An audit of the other places that edit or take over a string found none that assumes a non-atom.
- **`lhns/rquickjs` `2c610128`** (branch `string-atom-reuse`, merged with `embedded-browser-patches` at `be9b1df`): the submodule at `d0885f5`.
- **Pin:** `2c610128cf1bb2ff2f2ddb354ca3393db2945563` in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). No upstream contact.
- **Always on:** not behind a define. A string's identity is not observable, so behaviour is unchanged; it allocates less.
- **Why:** docs/js/runtime-strings.md, design 2; measured there ("Design 2, built and measured").

## Amendment, 2026-12-08: JSON strings sized to their UTF-16 length (review fixes)
- **`lhns/quickjs-ng` `fce2511`** (branch `json-string-size-2`, one commit on `d0885f5`):
  - **Escaped and non-ASCII strings:** `json_parse_string`'s second scan counts the units the parser writes (one per escape, one per UTF-8 sequence, two above U+FFFF) and whether any is at 0x100 or above. The buffer starts at that size and width (`string_buffer_init2`).
    - Before (amendment 2026-12-07), the buffer was 8-bit at the source byte count. The first 16-bit unit widened it to twice that, and the arena keeps a block that shrinks within its class.
    - So escaped or CJK strings kept 2 to 6 times their size: 288 B against 80 for 24 units on 32-bit.
  - **Length limit:** both paths throw `RangeError` again over `JS_STRING_LEN_MAX`; 64-bit hosts truncated.
  - **Memory report:** `JS_ComputeMemoryUsage` no longer counts module export var refs twice. They are GC objects, counted once from the GC list since `memory-usage-complete`.
  - **Test:** `json-string-test.c` adds the block size of escaped and UTF-8 CJK strings, and failed before the fix.
- **`lhns/rquickjs` `a8af244b`** (branch `json-string-size-2`, one commit on `2c610128`): the submodule at `fce2511`.
- **Pin:** `a8af244baa621e3bd16a8c027dfd6c65cfe86ce8` in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). No upstream contact.
- **Found by:** an independent review of the 2026-12-07 amendment.

## Amendment, 2026-12-09: responsive images
- **Blitz patch, pin now `96d383ab9f5c738180b0fa580f2ec85b93a56520`** (blitz-dom only; branch `responsive-images`, on `host-string-copies`, the previous pin `1133a834`):
  - `ffe62944`: `srcset`, `sizes` and `<picture>`/`<source>` chosen per the HTML spec (`responsive.rs`). The srcset parser follows "parse a srcset attribute"; `sizes` and `<source media>` go through stylo's `SourceSizeList` and `MediaList` against the document's device. A `<source type>` is checked with `DocumentConfig::image_types`, and candidates are picked for `DocumentConfig::image_pixel_ratio` (default: the viewport's scale): the smallest density that reaches it, else the densest.
  - The image is laid out at its natural size over its density, per node. The node's copy of `RasterImageData` shares the pixels.
  - The selection state is a side table on the document, for responsive images only, so no element pays for it.
  - It is chosen again when the page changes `src`, `srcset` or `sizes`, a `<source>`'s attributes or a `<picture>`'s children. A viewport or ratio change also re-selects, but keeps a larger image of the same source set while it still covers. A different `<source>` (art direction) is always taken.
  - An image that arrives for a node that no longer wants it is not applied, for a plain `src` too. Before, a late answer for an old `src` replaced the new one.
  - `706acad1`: leaves an unrelated file as it was (formatter churn in `ffe62944`).
  - `32eba403`: an image with nothing to choose yet (a `<picture>` whose sources do not match, no `src`) keeps its entry, so a viewport change can still give it one.
  - `d61655cf`: a `<source>` without `sizes` takes the `<img>`'s, as the current spec's "update the source set" says (before: `100vw`); removing a responsive `<img>`'s `src` chooses again.
  - `e47342d6`: the late-arrival check compares an absolute `src` as it is. Parsing a `data:` URL again on every arrival cost bigpage's layout step 50 M instructions on the P4 (+31 %, cross-p4 speed gate).
  - `2ed9073e`: a failed image clears its pending entry (the image handler had no `error`, so every later request for that URL waited forever) and the selection that chose it, so choosing it again fetches.
  - `96d383ab`: an image result is filed under the URL Blitz asked for, whatever URL the provider answers with. Before, a redirect's final URL never matched: the `<img>` stayed empty, or stayed pending forever on an undecodable body. A failed candidate is fetched again by a page change, not by a resize.
- **Wiring:** the same pin in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). The core sets `image_types` (what `deliver` and Blitz decode: JPEG, WebP, PNG, GIF, SVG with feature `svg`) and the ratio (`Config::device_pixel_ratio`, 1 on the boards).
- **Why in the fork:** only the fork's `load_image` knows which node asks for which URL, and it sees every DOM change that re-selects. The core's request path sees URLs only.
- **Not done:** `sizes="auto"` (it falls back to `100vw`); a `<source>`'s `width`/`height` as the image's dimension attributes; density for SVG images.

## Amendment, 2026-12-09: a usvg fork, and SVG built within a budget
- **Fork:** `lhns/resvg`, branch `embedded-browser-patches`, on `5bdbae64eefadc4bf0caa56dcf91702037929086`, the usvg 0.50.0 release commit (from `.cargo_vcs_info.json`). `crates/usvg` and `crates/svgtypes` match the published usvg 0.50.0 and svgtypes 0.16.2, except for tests and docs not packaged. Pinned at `78e8bd83888ff9e3504c56fa957548d3a63bd528`.
  - `a1130ccd`: `Options::budget`, an `Arc<Budget>` (max nodes, max bytes, with counters readable after parsing).
    - It is shared by the whole conversion, nested SVG images included.
    - Every node usvg adds is charged with what it owns: path data, ids, dash arrays, text with its glyph paths.
    - Also charged: clip paths, masks and filters made per use, paint server copies, the XML and svgtree while they are held (given back when dropped), and text layout before it runs.
    - Past either limit the conversion stops and fails with `Error::ElementsLimitReached`. Nested SVGZ is decompressed within what is left.
    - With no budget nothing changes: the usvg tests and the 1,789 resvg render tests pass. `tests/budget.rs` covers `<use>`, a duplicate id, two hrefs, markers, nested SVG and SVGZ.
  - `28910039`: the XML tree is charged as roxmltree reserves it, 80 B per `<` and `=` plus 1 B per byte (`Budget::xml_bytes`). roxmltree sizes its vectors from those counts before it parses, wherever they are: 72 MB for 1 MB of `=` in a comment. `Budget::refund` is public, so an embedder that parses the XML itself charges it the same way.
  - `42cd3001` (with `3a0c277c`, a clippy fix): `xml_bytes` adds what the DTD's entities expand to where they are referenced, as roxmltree expands them (first declaration wins, parameter entities too, external ones empty, 10 deep): twice their length, plus an entry per `<` and `=` in them. Past 256 KB of expansion (`Budget::MAX_ENTITY_BYTES`), or a DTD it cannot read, it is `u64::MAX`. Before, 11 KB of nested entities expanded to 200 MB ahead of any budget. Each raster in an SVG is charged 8 B per pixel with its data, bitmap emoji glyphs included.
  - `d1d857d4`: the DOCTYPE is read strictly for that estimate. The prolog is skipped as XML defines it, so a DOCTYPE in a prolog comment or processing instruction no longer hides the real one. A parameter entity reference, anything the scan cannot read, or a second DOCTYPE is unbounded. The larger of two declarations counts, and a character reference in a value counts as an entry.
  - `78e8bd83`: the objectBoundingBox paint-server pass checks the budget before each node and charges each gradient or pattern copy before making it (4,000 stops on 4,096 nodes peaked at 203 MB). An entity value's character references are decoded as on declaration, so `&#38;a0;` counts as the reference it becomes.
- **Blitz patch, pin now `d8b57488356187197ea847688945b2135b616378`** (blitz-dom, blitz-paint; branch `svg-budget`: four commits on `1133a834`, a merge of `responsive-images` at `96d383ab` (the amendment above), then `f9a649d0`, `d8b57488`, `a53bbf10`, `9e0cb513`, `1cfc77fe`, `c4fd764e`, `ca90d7d7` and `6ec34bac`):
  - `de9ec623`: `util::SvgLimits` (a budget and a pixel cap). The embedder sets it for SVG images with `util::with_svg_limits` around `NetHandler::bytes`, and for each inline `<svg>` with `BaseDocument::set_svg_limits` (a fresh budget per parse).
  - With limits, an SVG using `<pattern>` fails, and so does one with a `data:` raster over the cap. Other rasters are charged 8 B per pixel. An image copied from the image cache is charged. A failure spends the budget, so the embedder can tell it apart.
  - `c7fcdd27`: with limits, the XML tree is charged before it is parsed and given back after. SVGZ is refused, since the embedder decompresses within its own limit. A sub-document (iframe) takes its parent's inline limits.
  - `05925170`: `SvgLimits::placeholder`, which the image handler decodes instead of an SVG image over its budget, so it shows the grey placeholder as other refused images do. The inline hook is an `Arc`'d closure (`util::SvgLimitsFn`), so the embedder passes its configured `Limits`.
  - `dd37b7f4`: blitz-paint charges each SVG image placement its tree's cost (`SvgImageData::cost`) against `BaseDocument::set_svg_paint_allowance`, counted afresh per paint call (band). Past the allowance a placement is a grey rectangle. With limits, elements nest at most 128 deep (usvg's `max_depth`; usvg and anyrender_svg recurse per level), and layered groups at most 64 deep, nested SVG images included. Deeper SVGs spend the budget.
  - `f9a649d0`: an SVG draw goes through `svg_work::Bounded`, a scene wrapper that counts what anyrender_svg emits: path segments (dashes expanded), layers (filters weigh more) and glyphs. A draw may emit `DRAW_WORK`, a paint call `BAND_WORK`; past either, nothing more is emitted and the grey placeholder covers the image. A dash period under one device pixel is lengthened to it first. It applies when the embedder set a paint allowance.
  - `d8b57488`: what a tree's draw emitted at a scale is kept (per thread, weakly), so a tree over its limit is the placeholder in later bands without being walked again (anyrender_svg walks the whole tree even when nothing more is emitted).
  - `a53bbf10`: the draw goes through `render_svg_tree_until` (the anyrender fork below), so the walk stops at the bound. Fills, strokes and layers also count the device pixels they cover in the band. A draw cut short by what the band had left is remembered as at least that much. A wall-clock backstop allows the SVG draws of a band 50 ms (1 s in debug builds); past it the rest are the placeholder, and a draw that ran out of time stays the placeholder at that scale.
  - `9e0cb513`: a stroke counts its length times its width (in the share of its bounds in the band); fills and strokes count one unit per 32 device pixels, layers per 16, filtered layers per 2.
  - `1cfc77fe`: with limits, an SVG using `<feImage>` fails like one using `<pattern>`, nested SVG data included: anyrender_svg renders its content into a scene of its own, outside the paint counter.
  - `c4fd764e` and `ca90d7d7`: stroked segments weigh 14 units (a 70,000-segment stroked path held about 690 B a segment while painting), filled ones 2. The SVG draws of a frame may take 150 ms (3 s in debug builds), reset by `set_svg_paint_allowance`. A tree that runs out of time with at least half a band's time to itself is over at every scale.
  - `6ec34bac`: a visible path whose segments alone would take the draw past its limit stops the walk before anyrender_svg converts it (v-bigpath's 70,000-segment path held about 8 MB as a `BezPath` before its stroke was refused).
  - The fork's workspace patches usvg and svgtypes to the same `lhns/resvg` revision.
- **Wiring:** the Blitz pin, `usvg` and `svgtypes` in the root manifest and every board manifest (`scripts/check-pins.py`). The boards do not build usvg, so their lock files list the two as unused patches.
- **Why:** PR 162's core counted what usvg would build in a mirror of its expansion, and an independent review found it diverged: duplicate ids, two hrefs, markers per vertex. 2 KB files reached 106-500 MB. A budget inside usvg cannot diverge from it (docs/m1/svg-icons.md, "SVG files").
- **Bump rule:** as for Parley: a new branch from the new release commit, cherry-pick, re-pin all manifests. The usvg commit touches only `crates/usvg` (and the two `Options` literals in the binaries).

## Amendment, 2026-12-10: an anyrender fork, so an SVG draw can stop
- **Fork:** `lhns/anyrender`, branch `embedded-browser-patches`, on `5d59eaea58a09ed854512d9949c790df8489c29b`, where `crates/anyrender` is the published 0.15.1 (from its `.cargo_vcs_info.json`) and `crates/anyrender_svg` matches the published 0.16.0 (tests and docs aside). Pinned at `95638eeb78cda6521c76ef03af7bffc6b3d3db8f`.
  - `3a880815`: `anyrender_svg::render_svg_tree_until(scene, tree, transform, stop)`. `stop` is checked before each node (groups, clip path contents, masks, nested SVG images, text). Layers pushed are still popped. `render_svg_tree` never stops, as before.
  - `95638eeb`: `stop` is given the node, so an embedder can stop before converting a path too large to draw.
- **Wiring:** `anyrender`, `anyrender_svg` and `image_filters_types` (the published 0.1.0, which anyrender's `Filter` comes from) are patched at that revision in the root manifest, every board manifest (`scripts/check-pins.py`) and the Blitz fork's workspace. anyrender comes from the same commit as anyrender_svg, so there is one copy; its sources are the published 0.15.1, so the boards build the same code.
- **Why:** blitz-paint counts the work an SVG draw emits and emits nothing past its bound, but anyrender_svg kept walking and converting the rest of the tree: 20 placements of a clip path of text took 5 s, then 17 s a frame (docs/m1/svg-icons.md, "SVG files").
- **Bump rule:** as for Parley: a new branch from the new release commit, cherry-pick, re-pin all manifests.

## Amendment, 2026-12-29: Date's zone hook, strict exotic refusals, the scripting flag
- **`lhns/quickjs-ng` `b0ec45e`** (branch `date-tz-hook`, one commit on `fce2511`):
  - `JS_SetTimezoneOffsetFunc(rt, func)`: `Date` asks `func(ctx, ms, is_local)` for UTC minus local time in minutes instead of the C library, a local time being converted passed as such. The host answers from `Config::time_zone` (ADR 0032). Unset, nothing changes.
  - An exotic `set_property` that returns false without an exception gets the throw flags applied (`TypeError` in strict code), as an ordinary read-only property does. rquickjs drops the flags before its classes see them, so a `NamedNodeMap` index write was silent in strict code. A handler that applied them itself (Proxy) is unchanged.
  - **Tests:** `api-test.c` `timezone_offset_func` and `exotic_set_refusal_throws_in_strict_code` (the second fails without the fix).
- **`lhns/rquickjs` `8f762929`** (branch `date-tz-hook`, one commit on `a8af244b`): the submodule at `b0ec45e`. The hook is declared in `embedded-browser-js` (`host/bind.rs`): the pre-generated bindings predate it.
- **Blitz patch, pin now `76eb9cb0a89797c875c8f58e652eef6503debed9`** (branch `scripting-noscript`, four commits on `6ec34bac`): `DocumentConfig::scripting`, the HTML spec's scripting flag (default off, as before). With it the parser reads `<noscript>` as raw text in documents and `innerHTML` fragments, the serializer writes that text unescaped, and `noscript { display: none !important }` hides it (the default sheet's `@media (scripting)` rule never applies: Servo's Stylo has no `scripting` feature). That rule is a user-origin sheet, parsed once (`UserAgentStylesheet::scripting_sheet`): only the UA's own `!important` rules outrank it, and it is not part of Stylo's cached UA cascade data. As a second UA sheet (`788bdcab`), documents with and without scripting each had their own UA data, built again on a switch: the P4 speed gate's first page after a scripted one styled 34 % slower. `add_user_agent_stylesheet` and `remove_user_agent_stylesheet` find it among the user-origin sheets too (`76eb9cb0`). Sub-documents keep the flag off. Tests in `blitz-html` (`scripting_tests`) and `blitz-dom` (`scripting_sheet_tests`).
- **Wiring:** the pins in the root manifest, every board manifest and the lock files (`scripts/check-pins.py`). The core sets `scripting` when the host runs scripts and the policy allows the page (docs/js/j2-design.md, section 11). The fork branches `embedded-browser-patches` are not moved.

## Amendment, 2026-12-30: inline style updates
- **Blitz patch, pin now `ac58987be787d7062387cdf8b3f917ba733d2e9a`** (branch `style-attr`, three commits on `76eb9cb0`): `ElementData::set_style_property` follows Gecko's CSSOM update: it prepares the change under the read lock and reports none (no restyle hint) when nothing changes, else updates in place, so a declaration keeps its position and a normal write replaces an important one. `Document`/`DocumentMutator::set_style_property_with_priority` takes the priority. `DocumentMutator::set_style_attribute_text` sets the `style` attribute's text without reparsing the block, with `set_attribute`'s snapshot and invalidation, so `[style]` and `[style*=..]` rules follow a property write. The core keeps the attribute in step with the block (`DomFacade::style_written`).
