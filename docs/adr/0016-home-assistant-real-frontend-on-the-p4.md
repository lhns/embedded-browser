# 0016. Home Assistant: the real frontend on the P4

Status: Proposed
Date: 2026-12-02

## Context
- **The owner's goal** (2026-12-02): run Home Assistant's real frontend on the ESP32-P4 (not the S3), with no proxy and no remote server. The memory budget goes up to what is really free on the P4: 24 MB of 32 is the working hypothesis, until the firmware-truth measurement (PR #82).
- **ADR 0004** sent HA to remote mode (J3, Proposed).
- **This ADR's first draft** (branch `ha-design`, PR #84) chose HA-lite, our own Lovelace subset, after measuring 11.3 MB of eager code RAM.
- **The measurement of what actually runs** ([docs/js/home-assistant-real.md](../js/home-assistant-real.md), PR #88):
  - 1.78 of 4.30 MiB of loaded JS runs;
  - live JS data is 7.2–13.7 MiB;
  - the page is 4 444 nodes with 258 shadow roots.
- **The levers:** a lean build, a lazy-function QuickJS fork and native `Intl` bring the real frontend within a 24 MB budget, if live data is near the low end.
- **The design:** [docs/js/ha-real-design.md](../js/ha-real-design.md).

## Decision
- **The HA route is HA's own frontend on the P4.** We build a lean entrypoint from HA's source (Apache-2.0): one Lovelace view, no app shell.
  - It is emitted as classic scripts, so J2 gets no ES module loader.
  - It ships on the device as precompiled bytecode, built with the firmware for one pinned HA release: in a flash data partition by default, or on SD if the owner keeps room for OTA (owner questions 1 and 3 of the design).
  - A `Net` layer serves it under HA's origin, so J2's same-origin rule is unchanged.
- **Integrate first, then replace.** The bundle renders in the real J2 host on the PC by the cheapest means for each wall. Each cheap means is then replaced as its measured cost dictates, behind go/stop gates on time and memory (G0–G3).
- **The engine work this needs:**
  - custom elements, `ElementInternals`, observers and script-inserted scripts in the J2 host;
  - Shadow DOM and constructable stylesheets in the Blitz fork (ADR 0017);
  - an SVG path painter.
  - **If the gates need them:** a lazy-function QuickJS fork (`lhns/quickjs-ng`) and native English `Intl`.
- **An HA profile, P4 only.** It sets `page_heap` derived from the measured free PSRAM, longer time budgets, a one-screen strip cache, a 1 MiB stream bound and its own heap-cap tier.
  - It is all behind cargo features that are off on the S3.
  - Defaults do not change.
  - ADR 0011 stands: the profile overrides its limits for HA's origin only.
- **The HA version is a build parameter** (`tools/ha-lean/ha.toml`: core, frontend tag, test image).
- **Testing:**
  - only against the `eb-ha` container;
  - the bundle is built in CI from a pinned frontend tag and never committed.
- **HA-lite stays a test fixture only** (`testpages/js/ha-lite/`).
- **Supersedes ADR 0004's "Home Assistant only in remote mode".** J3 and J4 are no longer the HA path. The rest of 0004 stands.

## Consequences
- **Engine work:** months of it, about 4–6 months for the walls (#88). It may stop at G1 if live data in the J2 host is too large, with HA-lite as the fallback that already works.
- **New upkeep:**
  - Shadow DOM in the Blitz fork;
  - possibly a QuickJS fork;
  - a lean entrypoint and an rspack overlay to rebuild at every HA release.
- **HA releases monthly,** and the panel's bundle is tied to one release. After an HA upgrade the panel shows a version banner until its firmware or partition is updated.
- **Flash:** with the bundle on flash, the P4's 16 MB holds the app (about 9.5 MB) and a 4–6 MiB data partition, with no OTA slots. The real P4 image is already over 8 MiB (#82).
- **Out of scope:** custom cards, which are ES modules loaded at run time.
- **Memory pressure:**
  - Full GCs of a 12–15 MiB heap may take 70–300 ms on the P4 (an estimate), which G3 measures.
  - An app page at its memory limit shows an error screen instead of being cut.
- **A wider reach:** web components and Shadow DOM in the engine open other apps built on Lit, on the P4.
