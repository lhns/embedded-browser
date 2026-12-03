# 0020. Shadow DOM in the Blitz fork

Status: Proposed
Date: 2026-12-03

Re-lands the technical decision of ADR 0017 from the closed design PR #89 (branch `ha-real-design`), without its Home Assistant parts (ADR 0019: general features only). The numbers 0016 and 0017 stay with that branch.

## Context
- **Web-component pages need Shadow DOM:** Lit and similar libraries render into shadow roots, distribute light children through `<slot>`s, and style with `:host`, `::slotted` and `::part`. The J2 host's shim (docs/js/j2-design.md section 18) puts a shadow root in the light DOM as a container: no slots, scoping by host tag, no retargeting.
- **Our fork stubs every Stylo shadow hook,** as upstream Blitz still does. Upstream Blitz PR 892 (open, unreviewed, on Blitz 0.3.0-beta.2 and Stylo 0.21) implements shadow trees, slots and per-root styles as a composed view over an unchanged light tree.
- **Stylo 0.24 in Servo mode already parses and collects** `:host`, `:host()`, `::slotted()`, `::part()` and `:state()`, given the element hooks. It does not parse `:host-context()`.
- **Lit's styles:** without `adoptedStyleSheets`, Lit appends one `<style>` per style to every shadow root, so every instance re-parses its component's rules. Stylo shares one `CascadeData` across roots whose sheet lists hold the same `StylesheetContents` pointers (`Stylist::author_data_cache`).
- **The alternative,** rewriting component CSS into the light DOM, loses scoping, changes specificity, and needs per-site hand work.

## Decision
- **Shadow DOM goes in `lhns/blitz`,** behind a `blitz-dom` feature `shadow-dom`, off by default. The core and the J2 host turn it on through their own features; the S3 builds leave it off (flash).
- **The model follows PR 892,** ported to our base, not cherry-picked:
  - `Node::children` stays the light tree;
  - the composed tree is a view (`composed_children`) that style traversal, box construction, layout, paint and hit testing walk;
  - a shadow root is a `display: contents` node whose `parent` is its host but which is not among the host's `children`;
  - each root has its own Stylo `AuthorStyles`.
- **Per-node cost stays small:** shadow state (host link, slot assignment, root styles) is held out of line, so a node grows by at most one pointer with the feature on and not at all with it off. The non-shadow paths do not allocate more than today.
- **We add what the PR leaves out:** `::slotted`, `::part` with `exportparts`, `:host-context()` (rewritten before parsing into `:host(:state(<hidden id>))`, the hidden state kept by the fork from the host's shadow-including ancestors), `:defined`, `:state()`, closed mode, and constructable stylesheets.
- **Constructable stylesheets:** `CSSStyleSheet` and `replaceSync` parse once into a shared sheet, and `adoptedStyleSheets` hands the same sheet to every root, so a component's rules are parsed once and cascaded once per distinct sheet list. A `<style>` in a shadow tree whose text equals a live sheet's reuses its contents.
- **Every tree walk declares its tree** (docs/js/shadow-dom.md): composed for rendering and the event path; light within its scope for the DOM APIs; light plus shadow for document bookkeeping (in-document flags, cut, ledger, sweep, wrapper anchors, upgrades).
- **Events:** the core builds the composed path (a slotted node's parent is its slot); the J2 host retargets and implements `composedPath()`.
- **The J2 host keeps the shim's interface** (`shadow::attach_shadow`, `shadow_root`, `shadow_host`, `adopt`); with the engine feature on, they call the facade and the shim's container and CSS rewrite are not built.
- **Nothing goes upstream (ADR 0009):** PR 892 is read only. Each pin of the fork is an ADR 0009 amendment.

## Consequences
- **The node model is hard to reverse.** Once the cut, the ledger, the sweep, wrapper anchors and damage know about shadow roots, removing them is a rewrite.
- **Upkeep:** on a Blitz bump the shadow patches are the largest rebase. If upstream lands Shadow DOM differently, we move to theirs (a port of the walk table) or keep ours.
- **Pages without shadow roots render bit for bit as before** with the feature on (ADR 0015 exact tier); the goldens check it.
- **`:host-context()` is a rewrite, not a Stylo change:** its hidden state is recomputed after tree, attribute and state changes, not after hover, focus or active changes.
- **Ledger weights** for shadow roots, slots and shared sheets may need a refit (docs/m1/truncate.md method).
