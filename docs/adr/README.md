# Architecture decision records

Accepted ADRs are never edited, only superseded by a new one.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-std-only-esp-idf-targets.md) | Engine targets ESP-IDF std only | Accepted |
| [0002](0002-blitz-engine-stack.md) | Blitz as the engine stack | Accepted (owner decision after M0, 2026-11-27) |
| [0003](0003-core-api-single-dom-thread.md) | Core API on a single DOM thread (the API as built: [docs/api.md](../api.md)) | Accepted |
| [0004](0004-js-hybrid-strategy.md) | Hybrid JavaScript strategy (amended 2026-11-30: QuickJS-ng accepted as the engine, JS on the S3 too) | Accepted for the on-device engine; remote mode Proposed; its "Home Assistant only in remote mode" superseded by 0016 |
| [0005](0005-licensing.md) | Licensing and corpus policy | Accepted (deny part superseded by 0008) |
| [0006](0006-build-in-docker.md) | Build firmware in Docker | Accepted |
| [0007](0007-xtensa-fork-and-soft-atomics.md) | Xtensa: fearless_simd fork and software atomics | Accepted |
| [0008](0008-licence-exceptions-and-fork-sources.md) | Licence exceptions and fork sources | Accepted |
| [0009](0009-blitz-fork.md) | Blitz fork for rendering gaps (amended 2026-11-29: text heap, Parley fork, chunked parse with a stop, boxes in the parse progress) | Accepted |
| [0010](0010-storage-is-a-cache-not-swap.md) | Storage is a cache, not swap | Accepted |
| [0011](0011-script-host-on-the-dom-thread.md) | Script host on the DOM thread (J2 design) | Accepted (owner, 2026-12-01) |
| [0012](0012-panel-pixel-format.md) | Panel pixel format as a type parameter (e-paper: [docs/plat/epaper.md](../plat/epaper.md)) | Accepted |
| [0013](0013-panel-backend-trait.md) | Panel backend trait in the core (e-paper and LCD backends) | Accepted (built in E2, 2026-12-02) |
| [0014](0014-cut-documents-and-scaled-images.md) | Cut documents at the download limit, and decode images scaled in the core | Accepted (owner, 2026-12-01) |
| [0015](0015-paint-fidelity.md) | Paint fidelity tiers | Accepted (owner and advisor, 2026-12-01) |
| [0016](0016-home-assistant-real-frontend-on-the-p4.md) | Home Assistant: the real frontend on the P4 ([docs/js/ha-real-design.md](../js/ha-real-design.md)) | Proposed |
| [0017](0017-shadow-dom-in-the-blitz-fork.md) | Shadow DOM in the Blitz fork | Proposed |
