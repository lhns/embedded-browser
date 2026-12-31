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
//! | engine's fixed part outside `page_heap` (0.40 on wasm32; `DOC_FIXED` 0.50, ADR 0030) | −0.50 |
//! | **left for `page_heap`** | **27.17** |
//! | margin: some of TLSF's holes (see below) | −1.17 |
//! | **`PAGE_HEAP`** | **26.00** |
//!
//! Home Assistant (docs/js/ha-fit.md) needs 24 / 24.5 at 125 / 500 entities; at 26 a tap reads
//! 153 / 338 bodies again instead of 638 / 854 (docs/js/lazy-functions.md, "When bodies are
//! evicted"). The per-block cost is inside `page_heap` since ADR 0030 (the measured check counts
//! `alloc::tlsf_overhead` for every block), so the margin is for TLSF's holes only: the replay's
//! high-water is 1.48 MB (125 entities) and 1.18 MB (500) above Home Assistant's in-use maximum.
//! The margin does not cover a page whose own bytes fill `page_heap` with holes like those; HA
//! fits because its device peak at 26 is 24.1 / 25.1, not 26. Not measured on
//! a board (H1): esp-hosted's PSRAM use, the frame buffer and the real PSRAM probe; QEMU adds
//! its PSRAM window by hand.

/// `Limits::page_heap` on the P4.
pub const PAGE_HEAP: usize = 26 << 20;

/// `Limits::script_bytes` on the P4: one script, one script response, one `fetch` body and one
/// string crossing the DOM facade. Compiling a module peaks at 10.4 to 11.3 times its source in
/// the JS heap (Home Assistant's two largest, 618 and 450 KB, lazy, 64-bit count; 32-bit is
/// lower), plus the response and the source string: about 13 times in all. At 1 MiB one script
/// at the cap compiles within half of `PAGE_HEAP`, so it still loads next to a page of that
/// size's other half; Home Assistant's largest (`app.js`, 618 KB) is under it, where the core's
/// 512 KB refuses it. A crossing string at the cap is charged twice (2 MiB).
pub const SCRIPT_BYTES: usize = 1 << 20;

/// `Limits::subresource_bytes` on the P4, the core's 512 KiB: a stylesheet costs 1.1 to 1.3 KB
/// of heap a rule at 80 to 180 B a rule (docs/m1/heap.md, truncate.md), 6 to 16 times its
/// bytes, so a sheet at this cap takes 3 to 8 MiB, up to about a third of `PAGE_HEAP`. More
/// would let one sheet crowd out the page; images have their own cap (`image_bytes`).
pub const SUBRESOURCE_BYTES: usize = 512 << 10;

/// `Limits::subresources` on the P4: the core's 128 a document for its 9 MB, scaled with the
/// budget (26 / 9 is 2.9; 3 × 128). They count `<script src>`, stylesheets, images and fonts,
/// not modules a script imports; each costs at least its request and pending entry, and what
/// it delivers is charged to the budget anyway, so the count only stops a page that requests
/// without end before its bytes would.
pub const SUBRESOURCES: usize = 384;

/// `Config::strip_margin` on the P4: the strip cache holds the screen only (1.25 MiB against
/// 3.63 at the default 600 rows), which the budget above assumes. Scrolling fills bands as it
/// goes. Owner decision (2026-12-08): kept at 0; raise it if scrolling judders on the real
/// board, and lower `PAGE_HEAP` by the bands it adds (docs/plat/firmware-size.md).
pub const STRIP_MARGIN: u16 = 0;

/// The P4's limits: the core's defaults with the four above.
pub fn limits() -> embedded_browser::Limits {
    embedded_browser::Limits {
        page_heap: PAGE_HEAP,
        script_bytes: SCRIPT_BYTES,
        subresource_bytes: SUBRESOURCE_BYTES,
        subresources: SUBRESOURCES,
        ..embedded_browser::Limits::default()
    }
}
