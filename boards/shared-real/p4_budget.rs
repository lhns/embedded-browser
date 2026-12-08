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
//! | engine thread stack (large-sites preset; 0.75 without) | −1.00 |
//! | EspNet: 2 worker and 2 stream stacks | −0.11 |
//! | TLS, about 34 KB a connection, up to 4 at once (QEMU: +34.7 KB a fetch) | −0.13 |
//! | lwIP pbufs and esp-hosted queues in PSRAM (estimate; QEMU has no esp-hosted) | −0.20 |
//! | **free for the engine at boot** | **29.39** |
//! | strip cache at `STRIP_MARGIN` 0: the screen in 32-row bands (`Config::strip_cache_bytes`) | −1.25 |
//! | on-screen keyboard while shown (cache buffer of 1024x240 RGB565 and a row) | −0.47 |
//! | the engine's fixed part outside `page_heap` (0.40 measured on wasm32; ADR 0026 allows 0.50) | −0.50 |
//! | **left for `page_heap`** | **27.17** |
//! | margin: the allocator's per-block cost (0.3–0.4 at Home Assistant's peak) and holes | −1.17 |
//! | **`PAGE_HEAP`** | **26.00** |
//!
//! Home Assistant (docs/js/ha-fit.md) needs 24 / 24.5 at 125 / 500 entities; at 26 its bodies
//! stay in RAM (docs/js/lazy-functions.md, "When bodies are evicted"). Not measured on a board
//! (H1): esp-hosted's PSRAM use, the frame buffer and the real PSRAM probe; QEMU adds its
//! PSRAM window by hand.

/// `Limits::page_heap` on the P4.
pub const PAGE_HEAP: usize = 26 << 20;

/// `Config::strip_margin` on the P4: the strip cache holds the screen only (1.25 MiB against
/// 3.8 at the default 600 rows), which the budget above assumes. Scrolling fills bands as it
/// goes.
pub const STRIP_MARGIN: u16 = 0;
