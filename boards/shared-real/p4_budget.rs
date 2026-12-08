//! The P4's page budget (boards/p4-function-ev-real and boards/p4-qemu-browser include this
//! file with `#[path]`): what is left of the Function-EV's 32 MB of PSRAM once the firmware,
//! the network and the memory outside `page_heap` are taken, less a margin
//! (docs/plat/firmware-size.md, "P4 page budget").
//!
//! MiB, PSRAM:
//!
//! | | |
//! |---|---|
//! | PSRAM | 32.00 |
//! | DPI frame buffer, 1024x600 RGB565, one buffer | −1.17 |
//! | engine stack (large sites), EspNet (QEMU: +0.80 with the 0.75 stack), 2 streams | −1.11 |
//! | TLS, up to 4 connections at once (QEMU: +34.6 KB peak a fetch) | −0.13 |
//! | lwIP pbufs and esp-hosted queues in PSRAM (estimate; QEMU has no esp-hosted) | −0.20 |
//! | **free for the engine at boot** | **29.39** |
//! | strip cache at `STRIP_MARGIN` 0 (`Config::strip_cache_bytes`) | −1.25 |
//! | on-screen keyboard while shown (1024x240 RGB565 and a row) | −0.47 |
//! | engine's fixed part outside `page_heap` (0.40 on wasm32; ADR 0026: 0.50) | −0.50 |
//! | **left for `page_heap`** | **27.17** |
//! | margin: per-block cost and some of TLSF's holes (see below) | −1.17 |
//! | **`PAGE_HEAP`** | **26.00** |
//!
//! Home Assistant (docs/js/ha-fit.md) needs 24 / 24.5 at 125 / 500 entities; at 26 a tap reads
//! 153 / 338 bodies again instead of 638 / 854 (docs/js/lazy-functions.md, "When bodies are
//! evicted"). The margin does not cover a page whose own bytes fill `page_heap`: Home
//! Assistant's per-block cost (0.3–0.4) and holes (about 1.1 above its TLSF peak) would need
//! about 1.5; it fits because its device peak at 26 is 24.1 / 25.1, not 26. Not measured on
//! a board (H1): esp-hosted's PSRAM use, the frame buffer and the real PSRAM probe; QEMU adds
//! its PSRAM window by hand.

/// `Limits::page_heap` on the P4.
pub const PAGE_HEAP: usize = 26 << 20;

/// `Config::strip_margin` on the P4: the strip cache holds the screen only (1.25 MiB against
/// 3.8 at the default 600 rows), which the budget above assumes. Scrolling fills bands as it
/// goes.
pub const STRIP_MARGIN: u16 = 0;
