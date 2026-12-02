# 0004. Hybrid JavaScript strategy

Status: Accepted for the on-device engine and the S3 (owner, 2026-11-30); the remote-mode part stays Proposed; its "Home Assistant only in remote mode" is superseded by 0016 (Proposed)
Date: 2026-11-27, amended 2026-11-30

## Context
Home Assistant and ESPHome v2 need shadow DOM and custom elements, which Blitz lacks. Small scripts (custom dashboard, Tasmota, ESPHome v1, htmx) are within reach: QuickJS-ng is an official ESP-IDF component. v1 ships without JS.

The JS host spike (docs/m0/js-spike-results.md) confirmed the split: the small-script corpus fits in QuickJS-ng, Home Assistant does not. The owner prefers an engine written in Rust, but none passed the bake-off (docs/m0/js-engine-bakeoff.md): Boa, Nova and ViperJS abort the process on some runaway allocation, and Brimstone does not build for 32-bit.

## Decision
JS is a parallel track after M0. QuickJS-ng on the device for small scripts (J1, J2), plus a VNC-style remote mode (J3: client plus a companion Chromium container) for shadow-DOM single-page apps such as Home Assistant. Auto mode per origin (J4) comes after. Shadow DOM in Blitz is an upstream contribution, tracked and not planned.

Accepted by the owner on 2026-11-30:
- **Engine:** QuickJS-ng through `rquickjs`, the only C in the JS stack. Everything around it (bindings, web APIs, event loop, bytecode cache) is Rust, and the engine sits behind a small trait (`crates/embedded-browser-js`) so a Rust engine can replace it. ViperJS is the one to watch; the bake-off lists what it would need.
- **S3 too:** the S3 boards run JS on the device as well, although their flash is nearly full (0.1–0.3 MiB estimated to be left of the 8 MiB app budget). Room is made by trimming elsewhere; the 8 MiB budget is not raised without going back to the owner.

The remote-mode part (J3, J4) stays Proposed until H1 numbers exist.

## Consequences
- Home Assistant works only in remote mode, which bypasses this renderer.
- The on-device JS work does not block v1.
- We carry a C engine and its cross build (GCC for the C, bindgen for the bindings) on both ESP targets. The Xtensa realign scan covers the whole ELF, C included.
- Every S3 feature now competes with JS for the last flash; size gates in `budget.toml` check the images with and without JS.
