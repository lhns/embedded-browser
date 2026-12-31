# Shadow DOM in the engine (design, ADR 0020)

Shadow roots, slots, scoped styles, constructable sheets, retargeted events, `:defined` and `:state()` in the Blitz fork, the core's `Dom` facade and the J2 host. General web-platform work for pages built from web components (ADR 0019).

## Features
- **`blitz-dom/shadow-dom`** (fork): the tree, slots, the composed view, Stylo's shadow hooks, `:defined`, `:state()`, constructable sheets.
- **`embedded-browser/shadow-dom`**: turns the fork's on and adds the facade calls below. Off: the `Dom` trait and the core are unchanged (the S3 links the facade whole).
- **`embedded-browser-js/js-shadow-dom`**: turns on `js-web-components` and the core feature. The shim's rows stay; its seam (`shadow::attach_shadow`, `shadow_root`, `shadow_host`, `adopt`) calls the facade, and the container, the CSS rewrite (`scope.rs`) and the clone strip are not used. With both on, the engine wins.
- **S3:** off. **P4:** a board feature, measured, off by default until owner decision.

## Model (fork)
- `Node::children` is the light tree. A shadow root's `parent` is its host, but it is not among the host's `children`; Stylo never sees it as an element, and it boxes as `display: contents`.
- The composed tree is a view: a host yields its root's children, a slot its assigned nodes (its own children when none), any other node its children. Style traversal, box construction, layout, paint and hit testing walk it.
- Shadow state is held out of line: one pointer per node at most with the feature on, nothing with it off.
- Ids in a shadow tree are not in the document's id map; each root looks them up in its own tree. A node leaving the document leaves the map, also when it moves into a detached host's shadow tree.

## Every walk declares its tree

| walk | tree |
|---|---|
| Stylo traversal, box construction, layout, paint, hit testing, damage up to the box owner (`box_owner`, `in_fixed`) | composed |
| UI event path (Blitz `node_chain`) and the core's `path_of` | composed parents: slot for a slotted node, root, then host; roots stay in the path |
| JS `dispatchEvent` path | composed, cut at the root when `composed: false`; `target` retargeted per listener |
| facade reads: `parent`, `children`, siblings, `text`, `inner_html`, `query_selector`, `matches`, `closest`, `element_by_id` | light, within the scope it is called on; `parent(root)` is `None` |
| `is_connected` | shadow-including (through the host) |
| `getRootNode()` | the root; with `{ composed: true }`, through hosts to the document |
| `contains`, TreeWalker | light, within the scope |
| ledger and recount: `subtree_ids`, `subtree_cost`, `settled_cost`, `cost::walk` counts, `layout_may_change` | light plus shadow: every node once, a host's root with it |
| cut position (`find_cut`, `trim`, `last_block`) | light plus shadow for cost; a cut descends into shadow trees at any depth, in the ledger's order (a host's tree, then its light children): the last content of the deepest tree goes first, and what follows it in the ledger's order goes too; a root is never the cut (it stands for its first child); a cut that drops content logs one line |
| detached gate (`release`, `recount` roots, `sweep`) | Blitz parent: a root is never a detached root; it lives and dies with its host, and `release` of a host frees its shadow tree |
| wrapper anchors (`node::tree_root` for `wrap`, `adopt`) | through roots to the host: a shadow tree belongs to its host's anchor |
| custom element upgrades (`node::subtree` in `custom.rs`, `define`) | light plus shadow |
| page scripts scan (`walk`, `scan`) | light (scripts are not run from shadow trees) |
| form owner, label toggle, radio groups | within the node's own tree (a form does not own controls across a shadow boundary) |
| `pressed_rect` | composed |

## Facade (`embedded-browser/shadow-dom`)
- `attach_shadow(host, open) -> Result<NodeHandle, DomError>`, `shadow_root(host)`, `shadow_host(root)`, `composed_parent(node)`.
- `assigned_nodes(slot, flatten) -> Vec<NodeHandle>`, `assigned_slot(node)`, `take_slot_changes() -> Vec<NodeHandle>` (for `slotchange`).
- `sheet_new() -> Result<SheetHandle, DomError>`, `sheet_replace(sheet, css) -> Result<(), DomError>`, `sheet_release(sheet)`, `adopt_sheets(scope, &[SheetHandle])` (scope: the document or a root).
- `set_defined(node, bool)`, `set_custom_state(node, name, bool)`.

## Sheets
- `CSSStyleSheet` parses once (`replaceSync`, `replace`) into one shared sheet; every root that adopts it holds the same pointer, so roots with the same list share one `CascadeData` (Stylo's `author_data_cache`).
- A `<style>` in a shadow tree whose text equals a live one's reuses its parsed sheet.
- `:host-context(X)` is rewritten before parsing into `:host(:state(--eb-host-context-<hash>))` (selectors 0.24 does not parse it); the fork sets that hidden state on hosts whose shadow-including ancestors match X, after tree, attribute and state changes. The arguments are registered per document (dropped with it), at most 256 of at most 1024 bytes (past that the rule stays as written and Stylo drops it), and charged to the page (`host_context_bytes`).
- **Charges:** a constructed sheet at `SHEET` plus its rules by the sheet weights (210 B a rule, 25 a selector, 170 a declaration, 2 a byte; docs/js/budget-gap.md, "Style sheets against their bytes", 2026-12-31). Each distinct sheet list of a root builds its own cascade data (roots with `[shared, unique_i]` build one each): the fork counts the distinct lists and their selectors (`shadow_cascade_stats`) and the facade charges `CASCADE_SELECTOR` (260 B; 280 before, 430 on x86-64 before that) per selector and 2 KB per list (measured 2.1 KB). `adoptedStyleSheets` of a list no root has built is refused past the room (`RangeError`); a `replaceSync` is charged for every list holding the sheet; and the facade bounds what the fork may build at its next flush to what the room leaves, so a `<style>` with new text in a shadow tree past it gets its root no sheets instead of more cascade data. Page sheets (`<style>`, `<link>`) use the same sheet weights, with the document's cascade data. A `<style>` a script fills in a shadow tree is charged its sheet and text at the write (`dom/charge.rs`, `style_room`), refused past the room.
- `adoptedStyleSheets` lists are deduplicated (each sheet where it last occurs) and at most 1024 long.

## Events (J2 host)
- A light child of a host that no slot takes has no composed parent in the engine; the host's path for it falls back to its light parent (the host), so a `dispatchEvent` on it still reaches the host and the document.
- The core hands the composed path (root first). For each listener the host computes `target` and `relatedTarget` by retargeting against the listener's tree; `composedPath()` returns the path, without nodes inside closed roots the listener's tree cannot see. An event with `composed: false` that starts in a shadow tree stops at its root.

## Home Assistant's Overview (2026-12-03)
The stock frontend (HA 2026.11.3, demo config) in the release simulator with `js-lazy-functions`, `embedded-browser-js/js-shadow-dom` and `embedded-browser/svg-path`, logged in through seeded `hassTokens`, 1024x600.
- **First screen** ([PNG](shadow-dom-ha-overview.png)): sidebar, header, banner, the Bed Light tile, the Summaries and Areas cards with their text inside the cards and their MDI icons (svg-path). After 25 s: process heap 78.8 MB, JS heap 67.0 MB, 4629 nodes. That is x86-64, uncapped, with HA's Intl polyfills and no compiled-code store; on the `ha-fit` yardstick (wasm32, capped) the engine takes 0.4 to 0.55 MB less than the shim and needs 0.5 to 1 MB more `page_heap` ([ha-fit.md](ha-fit.md#real-shadow-dom-in-place-of-the-shim-js-shadow-dom)).
- **Tap** ([PNG](shadow-dom-ha-tap.png)): `--tap 418,160` on the tile opens the more-info dialog (the default tile action), `--tap 435,547` on its power button turns the light on. HA's REST API read `off` before and `on` after; the dialog updates to "71%". The dialog draws at the left edge instead of centered, and HA's ripple helper throws on the missing `Element.getAnimations()`.
- **Chromium** ([PNG](shadow-dom-ha-chrome.png)): chrome-headless-shell from the pinned Playwright image (docs/m1/side-by-side.md), same viewport and tokens, taken after the tap (light on). Against our first screen, luma differs by more than 24 on 5.6% of pixels, 2.6% beyond 1 px. Most of it is layout: Chrome puts the sections in two columns and adds the "Welcome Test" heading; ours stacks them in one column. Web fonts differ too (HA's Roboto there, our Noto Sans).
