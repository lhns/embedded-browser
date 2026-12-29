# Architecture decision records

Accepted ADRs are never edited, only superseded by a new one.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-std-only-esp-idf-targets.md) | Engine targets ESP-IDF std only | Accepted |
| [0002](0002-blitz-engine-stack.md) | Blitz as the engine stack | Accepted (owner decision after M0, 2026-11-27) |
| [0003](0003-core-api-single-dom-thread.md) | Core API on a single DOM thread (the API as built: [docs/api.md](../api.md)) | Accepted |
| [0004](0004-js-hybrid-strategy.md) | Hybrid JavaScript strategy (amended 2026-11-30: QuickJS-ng accepted as the engine, JS on the S3 too) | Accepted for the on-device engine; remote-mode clause superseded by 0019 |
| [0005](0005-licensing.md) | Licensing and corpus policy | Accepted (deny part superseded by 0008) |
| [0006](0006-build-in-docker.md) | Build firmware in Docker | Accepted |
| [0007](0007-xtensa-fork-and-soft-atomics.md) | Xtensa: fearless_simd fork and software atomics | Accepted |
| [0008](0008-licence-exceptions-and-fork-sources.md) | Licence exceptions and fork sources | Accepted |
| [0009](0009-blitz-fork.md) | Blitz fork for rendering gaps (amended 2026-11-29: text heap, Parley fork, chunked parse with a stop, boxes in the parse progress; 2026-12-03: QuickJS-ng and rquickjs forks) | Accepted |
| [0010](0010-storage-is-a-cache-not-swap.md) | Storage is a cache, not swap | Accepted |
| [0011](0011-script-host-on-the-dom-thread.md) | Script host on the DOM thread (J2 design) | Accepted (owner, 2026-12-01) |
| [0012](0012-panel-pixel-format.md) | Panel pixel format as a type parameter (e-paper: [docs/plat/epaper.md](../plat/epaper.md)) | Accepted |
| [0013](0013-panel-backend-trait.md) | Panel backend trait in the core (e-paper and LCD backends) | Accepted (built in E2, 2026-12-02) |
| [0014](0014-cut-documents-and-scaled-images.md) | Cut documents at the download limit, and decode images scaled in the core | Accepted (owner, 2026-12-01) |
| [0015](0015-paint-fidelity.md) | Paint fidelity tiers | Accepted (owner and advisor, 2026-12-01) |
| [0018](0018-lazy-function-bodies.md) | Lazy function bodies from stored bytecode | Proposed |
| [0019](0019-home-assistant-through-general-browser-features.md) | Home Assistant through general browser features (supersedes 0004's remote mode) | Accepted (owner, 2026-12-03) |
| [0020](0020-shadow-dom-in-the-blitz-fork.md) | Shadow DOM in the Blitz fork (re-lands closed PR #89's 0017 without its HA parts; walk table: [docs/js/shadow-dom.md](../js/shadow-dom.md)) | Proposed |
| [0021](0021-native-intl-english-with-current-rules-zones.md) | Native Intl: hand-written English, a current-rules zone table in flash | Proposed |
| [0022](0022-compact-arenas.md) | Compact arenas: QuickJS's small blocks without a header | Proposed |
| [0023](0023-code-constants-from-flash.md) | Code constants from flash: measure first, map only if it pays (design: [docs/js/flash-code.md](../js/flash-code.md)) | Proposed |
| [0024](0024-one-storage-layer-sd-then-flash.md) | One storage layer: SD, then flash; RAM is each consumer's own fallback (amends 0010's API) | Accepted (owner, 2026-12-04) |
| [0025](0025-function-stub-and-record.md) | A lazy function is a stub plus a record (extends 0018; design: [docs/js/code-to-store.md](../js/code-to-store.md)) | Proposed |
| [0026](0026-measured-bytes-check.md) | A measured-bytes check beside the page budget's estimate (supersedes the no-allocator-reads rule of `eng-cut-after-style`) | Accepted (owner: add the net, 2026-12-08); design proposed |
| [0027](0027-desktop-browser.md) | A desktop browser: winit and softbuffer, chrome drawn by the engine (design: [docs/desktop.md](../desktop.md)) | Accepted (owner, 2026-12-08) |
| [0028](0028-pack-store-segmented-log.md) | Pack store: a segmented append log behind the same `BlobStore` (amends 0024's tiers; design: [docs/plat/pack-store.md](../plat/pack-store.md)) | Proposed |
| [0029](0029-webp-in-the-core.md) | WebP decoded in the core with image-webp (amended 2026-12-26: all WebPs scale, lossy ones while they decode; ADR 0031) | Proposed |
| [0030](0030-measured-check-on-the-engines-own-bytes.md) | The measured check on the engine's own bytes (supersedes 0026's reading and `cut_at`; design: [docs/js/measured-redesign.md](../js/measured-redesign.md)) | Proposed |
| [0031](0031-image-webp-fork-row-wise-decode.md) | An image-webp fork for a row-wise lossy decode: large WebPs shrink while they decode | Proposed |
| [0032](0032-date-local-time-from-config.md) | Date's local time from `Config::time_zone`, through a QuickJS hook (one zone for `Date` and `Intl`) | Proposed |
