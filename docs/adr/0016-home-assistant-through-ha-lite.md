# 0016. Home Assistant through HA-lite, a page that Home Assistant serves

Status: Proposed
Date: 2026-12-02

## Context
The owner wants the user's Home Assistant dashboards on the panel, working by touch, with no extra server and no remote mode (2026-12-02). ADR 0004 sent HA to remote mode (J3, still Proposed). The measurements (docs/js/home-assistant.md) show:
- **HA's own frontend is a dead end on the device:** the default dashboard's 128 chunks take 11.3 MB of RAM at 32-bit for code alone, which is more than half of the largest budget there is (18 MB, docs/m1/heap.md).
- **No way around it in the engine:** QuickJS-ng cannot run bytecode from flash (`JS_READ_OBJ_ROM_DATA` is 0, and loading rewrites the bytecode).
- **The frontend also needs what J2 lacks:** shadow DOM, custom elements, asynchronous module loading and `Intl`.

## Decision
- **The HA path is HA-lite:** HA's own frontend does not run on the panel. HA-lite is a classic script on the J2 API, which we ship and HA serves from its `www` folder (`/local/eb/`), so every request is same-origin.
- **What it reads and does:** the user's Lovelace dashboard over the WebSocket API (`lovelace/config`). It draws a subset of the card types, follows only the shown entities' states (`subscribe_entities` with `entity_ids`, batched, one batch at a time), and calls services on taps.
- **Login:**
  - on the panel through HA's login flow (`/auth/login_flow`, then `/auth/token`);
  - only the refresh token is kept, in the device's `localStorage` (`BlobStore`);
  - the page holds no token, and a dedicated non-admin, local-only HA user is recommended.
- **Unsupported cards** show their type and their entity's state.
- **Large replies:** dashboards and registries larger than one 64 KB message get a message, not a retry.
- **This supersedes ADR 0004's "Home Assistant only in remote mode":** J3 and J4 are no longer the HA path. The rest of 0004 stands.

## Consequences
- HA works with no extra server. It shows a subset of what HA's frontend shows: no custom cards, no HA strategies (a per-domain fallback instead), no more-info dialogs, and no sliders or drop-downs until `eng-select-and-range-inputs` lands.
- **We depend on interfaces HA does not document:**
  - `/auth/login_flow` (verified on 2026.11.3 only);
  - the compressed `subscribe_entities` format;
  - Lovelace's card configuration;
  - the registry display list.

  HA releases monthly, so a corpus test with recorded fixtures guards it, and checks against a new release are maintenance.
- **The page is a product we ship:** card coverage, an install guide, and versioned URLs, because HA caches `/local/` files for 31 days.
- A refresh token sits in device storage as plain bytes until a per-device secret encrypts it.
- The panel boards that show HA need a `BlobStore`, mDNS for `.local` names and a `ws:` client on the device.
