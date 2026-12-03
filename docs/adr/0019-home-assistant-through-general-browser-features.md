# 0019. Home Assistant through general browser features

Status: Accepted (owner, 2026-12-03)
Date: 2026-12-03

## Context
- ADR 0004 planned a remote mode (a streamed Chromium) for Home Assistant, which needs shadow DOM and custom elements. Later work found other routes: a trimmed "HA-lite" page and, since 2026-12-03, the real frontend.
- The browser now has ES modules (PR #94), custom elements and a shadow shim (PR #93), and lazy function bodies (ADR 0018, PR #95). Home Assistant's stock frontend renders its login and Overview in the simulator (PR #97).
- The measured gap is large (docs/js/ha-stock-real-host.md on branch `ha-stock-host`): 53-55 MB at rest on the 32-bit build against about 29.6 MiB of PSRAM free on the P4 (an estimate, QEMU does not model PSRAM). 9.55 MB of it is the Intl polyfill's time-zone table. Start-up is estimated at 45-126 s on the P4. Work on the gap is ongoing.

## Decision
- The panel opens Home Assistant's own URL. There is no HA code, bundle, version pin or profile in the browser or the firmware.
- HA's stock frontend is supported through general features only: modules, custom elements, shadow DOM, Intl, lazy function bodies and the compiled-code store. A feature is built because web apps need it, never because HA does.
- HA-lite (a page served from HA's www folder) is kept only as a test fixture.
- Remote mode (J3) and automatic mode (J4) are out.

## Consequences
- Supersedes the remote-mode clause of ADR 0004; the rest of ADR 0004 stands.
- Whether the real frontend fits the P4 is open. It depends on native Intl, slot distribution and SVG icons, and on real PSRAM numbers from hardware. If it never fits, the panel still shows HA through whatever general features allow, and no HA-specific route is added.
- Each general feature is judged on its own merit and flash cost, with the S3 left off unless it fits.
