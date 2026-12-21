# 0027. A desktop browser: winit and softbuffer, chrome drawn by the engine

Status: Accepted (owner, 2026-12-08)
Date: 2026-12-08

## Context
- **Owner decision (2026-12-08):** ship the engine as a desktop browser for Windows and Linux too, with the OS's title bar and frame like Servo's servoshell, pitched as the most RAM-efficient browser on PC. Embedded stays the primary target: nothing in the core may regress for it.
- The simulator (`embedded-browser-sim`) already has a `Net` over ureq and rustls with WebSocket and EventSource, the JS host and a folder store, but its window (embedded-graphics-simulator on SDL2) has no chrome, a fixed size and an RGB565 framebuffer.
- A browser needs from the core what a panel never asked for: a forward history, a user navigation that keeps the history, reload and stop, the title, modifier keys, a resizable viewport, and 24-bit pixels.

## Decision
- **A new crate and binary**, `crates/embedded-browser-desktop` (`eb-desktop`). The simulator stays the measuring tool; its `SimNet` becomes a library module both use, with a waker so the desktop's event loop sleeps until the network has something.
- **winit 0.30 for the window and softbuffer 0.4 to present**, on the CPU. winit gives the native title bar and frame on Windows and X11, and client-side decorations on Wayland compositors that have none; softbuffer hands out the window's buffer as `u32` pixels, which the browsers render their damage into directly, so there is no framebuffer of our own. No GPU context: the engine rasterizes on the CPU anyway (vello_cpu), and a GPU context costs tens of MB.
- **The chrome is drawn by the engine:** a second `Browser` renders a small built-in HTML/CSS page (back, forward, reload/stop, the address field) into the top 40 px; the desktop crate reads its clicks and Enter through the event sink and writes its state by loading a new `data:` page. No UI toolkit (egui, GTK, Qt): each would add its own renderer, fonts and megabytes, against the pitch. The progress bar is two rows the desktop crate fills itself.
- **Core additions, additive only:** `PanelPixel for Rgb888` (`u32` `0x00RRGGBB`, softbuffer's layout), `Browser::{navigate, forward, can_go_forward, reload, stop, title, has_text_focus, key_with, cursor_at, resize, redraw}`, `Key::Char`, `Modifiers` and `Cursor`. No `Config` field is added and no board calls them (docs/api.md). One existing call does a little more: `back()` keeps the URL it leaves on a forward stack (a `String` a step, emptied by the next navigation), on the boards too.
  - Amendment (2026-12-21): `Config` has gained `heap`, `heap_alarm` (ADR 0030) and `store_secret` (the store) since; not by this change, and the decision stands.
- **Desktop defaults:** JS with the P4's features (behind the crate's `js` feature, which the packages enable), a page budget sized for a PC but still bounded (docs/desktop.md), the store of ADR 0024 with one `FolderStore` tier in the user's cache folder, and the existing user agent.
- **HiDPI is integer pixel replication** for now: the core has one device pixel per CSS px; at a scale factor of 2 or more the window shows each logical pixel as N x N. Fractional scales (1.25, 1.5) show the page at 100 %.
- **Packaging in CI:** a Windows x86_64 zip (MSVC, with icon and version info), a Linux x86_64 tar.gz and an AppImage, built and smoke-tested (Xvfb) on every PR and attached to the release on a `v*` tag.

## Consequences
- The desktop dogfoods the engine twice per window; whatever the toolbar page needs (an `<input>` that selects all on focus, `:active` buttons) is engine work that helps pages too.
- A second `Browser` costs its own document, stylist and renderer. Not measured apart: the whole browser on an empty page (toolbar, engine, fonts, runtime) is 12 MB private (docs/desktop.md), an upper bound.
- RGB888 doubles the strip cache against RGB565; `--rgb565` keeps the panel's format (dithered) for the leanest run, and the desktop's strip margin defaults to half a window instead of a screen.
- Real HiDPI (sharp text at 125 % to 200 %) needs a scale in the core (viewport, hit tests, damage and band rows in device pixels); parked (owner, 2026-12-08).
- The packages need nothing beyond the system's window libraries (X11 or Wayland, loaded at run time): TLS is rustls, fonts are built in.
