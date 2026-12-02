# 0017. Shadow DOM in the Blitz fork

Status: Proposed
Date: 2026-12-02

## Context
- **What HA's page needs** (ADR 0016): the default dashboard has 258 shadow roots, 271 `<slot>`s and 53 constructed sheets shared per component. HA's loaded chunks use 757 `:host`, 156 `::slotted` and 108 `::part` (docs/js/home-assistant-real.md).
- **Our fork stubs every Stylo shadow hook,** as upstream Blitz main still does. Upstream PR 892 (open, unreviewed, Blitz beta.2 and Stylo 0.21) implements shadow trees, slots and per-root styles as a composed view over an unchanged light tree.
- **The alternative** is a build transform that renders HA in light DOM:
  - it hand-changes every slotting component and rewrites its CSS at every HA release;
  - it loses style scoping;
  - it cannot reach custom cards.
- **Lit's styles:** without `adoptedStyleSheets`, Lit appends one `<style>` per style to every shadow root, so every instance re-parses its component's rules.
- **Stylo's sharing:** Stylo shares one `CascadeData` across roots whose sheet lists hold the same `StylesheetContents` pointers (`author_data_cache`).

## Decision
- **Shadow DOM goes in `lhns/blitz`,** behind a `blitz-dom` feature `shadow-dom` that the S3 builds do not enable.
- **The model follows PR 892,** ported to our base:
  - `Node::children` stays the light tree;
  - the composed tree is a view (`composed_children`) that style, layout, paint and hit testing walk;
  - a shadow root is a `display: contents` node whose parent is its host;
  - each root has its own Stylo `AuthorStyles`.
- **We add what the PR leaves out:** `::slotted`, `::part`, `:state()` and closed mode.
- **Constructable stylesheets in the fork:** `CSSStyleSheet` and `replaceSync` parse once into a shared `Arc`, and `adoptedStyleSheets` hands the same `Arc`s to every root. So a component's rules are parsed once and cascaded once per distinct sheet list.
  - A `<style>` in a shadow tree whose text matches a live sheet reuses its contents.
- **Every tree walk in the core and the J2 host declares its tree:** light, composed, or light plus shadow (the table in docs/js/ha-real-design.md section 2.3).
- **Events** get the composed path and retargeting in the J2 host.
- **Nothing goes upstream (ADR 0009):** we read PR 892, but we don't comment on it or contact anyone. Each landing is an ADR 0009 amendment with the pin.

## Consequences
- **The node model is hard to reverse.** Once the cut, the ledger, the sweep, wrapper anchors and damage know about shadow roots, removing them is a rewrite.
- **Upkeep:**
  - On a Blitz bump, the shadow patches are the largest rebase.
  - If upstream lands shadow DOM differently, we either move to theirs (a port of the walk table) or keep ours.
- **The goldens must stay bit-exact** with the feature on (ADR 0015 exact tier).
- **Ledger weights** for shadow roots, slots and shared sheets need a refit (docs/m1/truncate.md method).
- **HA's components keep working across releases,** and so do other Lit or web-component pages on the P4.
