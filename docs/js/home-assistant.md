# Home Assistant on the panel (measure and design)

Owner goal (2026-12-02): the user's Home Assistant dashboards show on the panel and respond to touch, with no extra server and no remote mode. Date: 2026-12-02. ADR: [0016](../adr/0016-home-assistant-through-ha-lite.md) (Proposed). Inputs: ADR 0004 and 0011, [docs/m0/js-spike-results.md](../m0/js-spike-results.md), [j2-design.md](j2-design.md) sections 4, 6 and 11 to 15, [docs/m1/heap.md](../m1/heap.md).

Test instance: Home Assistant 2026.11.3 (frontend 20261028.8), image `ghcr.io/home-assistant/home-assistant@sha256:24e541ddae5818bf8eb27898b9ba00d0c344a655aa5097e9e9bd4b19356be847`, `demo:` plus `default_config:` (125 entities), in a container named `eb-ha` that was removed afterwards. No real install was contacted, and no token is committed.

## Short answer

- **Route A, HA's own frontend, is a dead end.** For its default dashboard it loads 128 chunks. Compiled to stripped bytecode and loaded back, they take **11.3 MB of RAM at 32-bit for code alone**:
  - that is more than the whole 9 MB `page_heap`;
  - it is more than half of the 18 MB device total, the most any budget could reach (docs/m1/heap.md);
  - QuickJS-ng cannot run bytecode from flash.
- **Route B2, "HA-lite", works today on the host against a real HA.**
  - **What it is:** a 20 KB classic script served by HA itself from `/local/`.
  - **What it does:**
    - logs in through HA's auth API and keeps only the refresh token, in the device's `localStorage`;
    - reads the user's dashboard over the WebSocket API;
    - draws the entities, button, tile, gauge and light cards, and stacks;
    - subscribes to the states of the shown entities in batches;
    - calls services on taps.
  - **Run on the real J2 host:**
    - the simulator against `eb-ha`: log-in, the dashboard, toggles, brightness and the view tabs;
    - the replayed fixtures, including 500 entities: JS heap 1.5 MB at the peak.
- **Route B1, rendered templates, is rejected:**
  - `/api/template` is admin-only and returns plain text;
  - the user would write each dashboard again in Jinja.
- **Route B3, entities only, is folded into B2:** it is HA-lite's fallback when the user has no stored dashboard.
- **Limits that stay:**
  - **Dashboard size:** a dashboard larger than one 64 KB message, about 370 cards, gets a message instead.
  - **Sliders and drop-downs:** they wait for `eng-select-and-range-inputs`. Until then brightness moves in 10 % steps.
  - **On the device:** `.local` names and `ws:` must work on the chip (firmware work, `js-j2-on-device`).
- **Found while building:** an engine panic. Hiding a subtree that holds script-made nodes after a tap panics in Blitz ([below](#found-while-building-an-engine-panic)).

## Route A: HA's own frontend

### Why it failed in M0

[js-spike-results.md](../m0/js-spike-results.md) gives both reasons:
- **Heap:** 33.9 MB at 32-bit before anything rendered, with module sources kept.
- **Missing APIs:** custom elements, `attachShadow`, `CSSStyleSheet.replaceSync`, `MutationObserver`, and `Intl`, which HA polyfills and then fetches locale data for.

M0 stopped at the auth stage. This run goes past it and splits code from everything else.

### Method

- **The frontend:** copied out of the test image's `hass_frontend` (frontend 20261028.8) into the scratchpad, not committed.
  - 1 166 chunks in `frontend_latest`, 25.8 MiB of JS.
- **Which chunks a dashboard loads:** the user's real dashboard loads, measured in headless Chrome against `eb-ha` over the DevTools protocol (`tools/js-spike/ha/chunks.mjs`):
  - the default "Overview" (HA 2026.11's generated home panel) requests 128 chunks;
  - a stored Lovelace dashboard with the five card types requests 125 chunks.
- **Code size:** `tools/js-spike/examples/ha_gate.rs code` does three things for the 128 chunks:
  - compiles each chunk as a module;
  - writes it as bytecode stripped of source and debug info (`JS_WriteObject`);
  - loads every blob back into one runtime (`JS_ReadObject`) and reads QuickJS's own count.

  32-bit figures come from the wasm32-wasip1 build under Node, as in the heap-cap gate.
- **How far it gets:** `ha_gate run` runs the frontend in the M0 harness (stub DOM, canned replies).
  - The replies were recorded from `eb-ha` (`ws_call.py`, `mk_fixtures.py`).
  - A seeded `hassTokens` gets it past the login (`index-eb.html`).

### Numbers

| what | chunks | source | stripped bytecode (flash) | in RAM from bytecode, 32-bit | in RAM, x86_64 | compiled from source, source kept, 32-bit |
|---|---|---|---|---|---|---|
| default dashboard ("Overview") | 128 | 4.43 MiB | 5.48 MiB | **11.27 MiB** (function bytecode 2.49, atoms 1.25) | 13.55 MiB | 25.03 MiB |
| harness start-up (core, app and what they import during load) | 98 | 4.39 MiB | 5.41 MiB | 11.25 MiB | 13.68 MiB | 24.04 MiB |
| all of `frontend_latest` | 1 166 | 25.84 MiB | 33.18 MiB | — | 75.85 MiB | — |

- **How far it got in the harness** (x86_64, stub DOM excluded from the heap):
  - **Load:** 96 modules (3.9 MB of source), taking about 1 s to compile on the host.
  - **Locale data:** it fetched the Intl polyfills' data, including `add-all-tz.json`, which is 1.3 MB by itself.
  - **Socket:** the WebSocket authenticated, and the frontend sent its 13 subscriptions, `lovelace/config` and `lovelace/resources`.
  - **Rendering:** nothing rendered. `<home-assistant>`'s shadow root holds only a Lit marker, and `hass.states` stayed empty; the cause was not traced.
  - **Peak heap:** 49.2 MB at that point (17.3 MB during the script phase).
  - The 32-bit run of the same crashed in Node's WASI and was not chased. At M0's 64-to-32-bit ratio (1.15–1.3) it would be about 38–43 MB.
  - The harness also had to put `OPEN`/`CLOSED` on `WebSocket.prototype`: HA's websocket library reads `socket.OPEN`.
- **Chrome, for reference:** the same dashboard rendered in headless Chrome holds 14.1 MB of V8 heap after a GC. V8 keeps far less per function than QuickJS: it compiles lazily and has no per-function atoms.
- **Message sizes on the 125-entity demo,** which the frontend asks for at start-up, against the panel's 64 KB per-stream bound:
  - `get_services` is 56 KB;
  - `config/device_registry/list` is 44.6 KB;
  - the `entity_component` translations are 62 KB.

  It also asks for `coalesce_messages`, which bundles replies into larger messages. A real install passes the bound at start-up.

### The tricks, costed

1. **Bytecode in flash, not RAM: not available.**
   - **The flag is a no-op:** the vendored `quickjs.h` (rquickjs-sys 0.14.0, QuickJS-ng 0.16.2) defines `JS_READ_OBJ_ROM_DATA (0) /* avoid duplicating 'buf' data (obsolete, broken by ICs) */`. rquickjs's `Module::load` passes it (`value/module.rs:345`), to no effect.
   - **Bytecode is rewritten as it loads:** `JS_ReadFunctionBytecode` copies each function's bytecode into its own heap block and rewrites the atom indices in it (`put_u32`), so the bytes must be writable.
   - **An engine fork would not save enough:** function bytecode is only 2.49 of the 11.27 MiB. The rest is function objects, atoms, constant pools, closure variables and module records, so even a fork that ran bytecode in place would save at most about 22 %.
2. **Shadow DOM in the engine: Stylo has the hooks; Blitz stubs every one.**
   - **What Stylo 0.24 has:** `TShadowRoot` (`host`, `style_data`), `TElement::shadow_root`, `containing_shadow`, `each_applicable_non_document_style_rule_data`, `implicit_scope_for_sheet_in_shadow_root` and `has_part_attr`.
   - **What our Blitz fork does with them** (pin a4e354c7, `blitz-dom/src/stylo/dom.rs`):
     - `TShadowRoot::host` and `style_data` are `todo!("Shadow roots not implemented")`;
     - `shadow_root` and `containing_shadow` return `None`;
     - `has_part_attr`, `exports_any_part` and `parent_node_is_shadow_root` return `false`;
     - `containing_shadow_host` returns `None`.
   - **What engine support needs:** a shadow-root node kind; per-root cascade data; the flat tree (slots) in layout, paint, hit testing and events; `:host`, `::slotted` and `::part`; constructable stylesheets (`adoptedStyleSheets`, `replaceSync`); and event retargeting.
   - **The polyfill instead:** ShadyDOM plus ShadyCSS plus Lit's polyfill-support. That is tens of KB more script, JS state per node, patched DOM accessors and a working `MutationObserver` (a stub in J2).
   - Either is weeks of work, and it does not move the code-size gate.
3. **Custom elements and ES modules: J2 has neither, and QuickJS's loader is synchronous.**
   - **No modules in J2:** ADR 0011 says "There are no modules".
   - **The loader is synchronous:** QuickJS-ng's `JSModuleLoaderFunc` returns the `JSModuleDef*` at once (`quickjs.h`), and `js_dynamic_import_job` calls `JS_LoadModuleInternal` synchronously inside a job (`quickjs.c`). So every module must already be in memory when it is imported.
   - **The graph cannot be fetched ahead:** HA's rspack runtime computes chunk URLs at run time (`import("./"+o.u(a))` in `app.js`), so a scan of the sources cannot find them.
   - **What it would take:** either all 1 166 chunks on hand, or a loader that returns a synthetic module whose top-level `await` fetches the chunk and re-exports rspack's chunk shape. That shim is specific to the bundler.
   - **Custom elements:** they need the registry, upgrades and the reactions, and HA also installs a scoped-registry polyfill (its `index.html`).
4. **An HA memory profile on the P4: none fits.**
   - **The memory plan:** the P4 plan (docs/m1/heap.md) has 25.6 MB of PSRAM after framebuffers, network, ESP-IDF and the JS reserve, and a 25–30 % fragmentation margin brings that to the 18 MB engine-plus-strips cap.
   - **HA's code alone:** 11.3 MB is 63 % of the 18 MB, and 44 % of the whole 25.6 MB with no margin.
   - **What comes on top:** the app's live state, the shadow trees of the DOM, 1.3 MB of time-zone data, the engine's fixed 2 MB and the strip cache (3.6 MB at 1024x600).
   - So no page budget the owner could approve holds it, and none is proposed.

### Verdict

**Dead end, by the stop rule.**
- **The budget:** the largest budget the owner could approve is the 18 MB device total.
- **The code:** code alone takes 11.3 MB of RAM at 32-bit for the default dashboard, more than half of it, and the whole of `page_heap` and then some.
- **Bytecode in flash:** QuickJS-ng cannot do it, and even a fork would save at most 22 %.
- **The other gaps:** shadow DOM, custom elements, modules with asynchronous dynamic import, `Intl`, and start-up messages over 64 KB are each a project. None of them changes the verdict.

## Route B: fits by construction

### B1, HA renders HTML: rejected

- **The endpoint** (contributors docs, REST API):
  - `POST /api/template` with `{"template": "..."}` "renders a template and returns the result as plain text";
  - it needs `Authorization: Bearer` and is marked **Admin**.
- **What a panel would need:**
  - an admin account on a wall device;
  - every dashboard written again in Jinja (no reuse of the user's Lovelace dashboards);
  - htmx's JSON body extension;
  - a token header set from JS, so the same login code as B2 anyway.
- The WebSocket's `render_template` works for non-admin users (tested), but it is a subscription that returns text, not a page.
- B2 does more with less.

### B2, HA-lite: chosen

**What it is.** A page in `testpages/js/ha-lite/`: `index.html`, `ha-lite.js` (about 550 lines, 20 KB, classic script on the J2 API) and `ha-lite.css`.
- **Install:** copy the three files to `/config/www/eb/` on the HA host. The panel's start URL is then `http://<ha-host>:8123/local/eb/index.html`.
- **Query parameters:**
  - `?dashboard=<url_path>` picks a dashboard other than the default;
  - `?view=<path>` picks the first view.

**Origin.** The page is served by HA itself, so every request, the WebSocket included, is same-origin under J2's rule (j2-design section 6).
- **`/local/` needs no login:**
  - Verified on 2026.11.3: `GET /local/probe.html` with no credentials gives 200.
  - The http integration's docs say: "Files served from the `www` folder (`/local/` URL), aren't protected by the Home Assistant authentication".
- **HA caches `/local/` files for 31 days** (`Cache-Control: public, max-age=2678400`), and the core's HTTP cache honours that. A new version of the page needs a new URL: versioned file names or a `?v=` on the script.
- A `file:` page cannot reach HA under the same-origin rule, and that rule stays.

**Login.** No token is ever in the page.
1. **No stored token:** the page shows HA's login form, built from the login flow's schema.
   - `POST /auth/login_flow` `{client_id, handler: ["homeassistant", null], redirect_uri}` returns the form step.
   - `POST /auth/login_flow/<flow_id>` `{client_id, username, password}` returns `create_entry` with an authorization code. A wrong password gives the form again with `errors.base = "invalid_auth"`, and further steps (MFA) arrive as further forms.
   - `POST /auth/token` `grant_type=authorization_code` returns `access_token` (`expires_in` 1800 s) and `refresh_token`.
2. **Storage:** the refresh token alone goes to `localStorage` (`eb-ha.refresh`). On the device that is the `BlobStore` blob of the origin (j2-design section 15).
3. **Each connect** gets a fresh access token with `grant_type=refresh_token`.
   - A 400 or 403 means revoked or expired, and the page shows the login again.
   - Refresh tokens expire after 90 days unused (docs). The panel uses its token at every connect.
4. **Log out** revokes the token (`POST /auth/revoke`) and forgets it.

The `client_id` is the page's origin plus `/`. HA wants a URL on the redirect URI's host and port: a wrong `client_id` gives `invalid_request`, and a `file:` one "Invalid client id" (both tested).

**The login flow is not in the contributors docs.** They describe the redirect flow (`/auth/authorize`), whose login page is HA's own frontend (Route A), so a panel cannot use it. `/auth/login_flow` is what that page calls. It is verified live on 2026.11.3 only, so HA-lite depends on it staying stable.

**Account.** Recommended: a dedicated non-admin, local-only user (group `system-users`). Tested as such a user:
- `lovelace/config`, `config/entity_registry/list_for_display`, `subscribe_entities` with `entity_ids`, `call_service` and `render_template` all work;
- `/api/template` and `subscribe_trigger` are admin-only, and HA-lite does not use them.

**Data flow over the WebSocket API:**
1. `auth` with the fresh access token, then `lovelace/config` (`url_path` from the query, `force: false`).
2. **If there is no stored dashboard** (`config_not_found`) or the dashboard is a strategy, the fallback runs:
   - `config/entity_registry/list_for_display`, the compact registry;
   - one entities card per domain, without hidden, config and diagnostic entities.

   This is Route B3.
3. **The view's cards are drawn.**
   - Each entity a card shows is watched.
   - The page subscribes with `subscribe_entities` and `entity_ids`, in batches of 100 entity ids, **one at a time**: the next batch goes out once the previous one's full states have arrived.
   - Changes arrive as `c` diffs on the same subscription.
4. **A view change unsubscribes** the old view's subscriptions and subscribes the new view's entities.
5. **Taps call `call_service`:**
   - toggle;
   - `turn_on` for scenes and scripts;
   - `press` for buttons;
   - `light.turn_on` with `brightness_step_pct` ±10;
   - `perform-action` with its data and target;
   - `navigate` to a view.

**Cards.**
- **Drawn:** `entities` (rows with a toggle, run or press button), `button`, `tile`, `gauge` (a bar with the severity colours), `light` (the value with −, toggle and + buttons), `vertical-stack`, `horizontal-stack` and `grid`.
- **Views:** masonry views (`cards`) and sections views (the cards of every section, in order).
- **Anything else:** a card that names its type, and its entity's state when it has one.

**The 64 KB bound.**
- **What it is:** the host closes a WebSocket with 1009 when its unread messages pass 64 KB (`STREAM_QUEUE`, `host/net.rs`). It counts what is queued, not one message, so concurrent batches add up.
- **What fits:**
  - **States, unfiltered:** on the demo they cost 274 B per entity, so an unfiltered `subscribe_entities` fills 64 KB at about 240 entities.
  - **States, filtered:** a batch of 100 is 7–34 KB in the 500-entity fixture (lights carry the most attributes).
  - **Dashboard and registry:** these replies cannot be split.
    - `lovelace/config` costs about 175 B per card, so about 370 cards fill 64 KB (12 views of 32 cards is 71.6 KB).
    - `list_for_display` costs about 120 B per entity (10.6 KB for the demo's 89 entries), so about 540 entities fill it.
- **On a 1009:**
  - while it loads the dashboard or registry, the page says the dashboard is too large and suggests `?dashboard=`, instead of retrying in a loop;
  - while it loads states, it halves the batch (down to 5) and reconnects.
- **No coalescing:** the page never asks for `coalesce_messages`.

**Verified** (temporary, uncommitted harnesses; chunk 1 commits them as tests):

| run | setup | result |
|---|---|---|
| simulator against `eb-ha` (real `SimNet`, `QuickJsHost`, taps and on-screen keyboard) | the stored dashboard above, the non-admin user | log-in form, typed credentials, the dashboard with 8 cards and 2 tabs, "AC" toggled on HA (the state comes back through the subscription), brightness 71 → 51 % in two taps, the Climate tab re-subscribed, the unknown `thermostat` and `custom:` cards as text; 5 of 5 runs over `127.0.0.1`. Over `localhost` some runs tapped before the page had loaded: on this Windows host, `localhost` first tries `::1`, so the load is slow. |
| replayer, `fixtures.json` | sections view, 12 entities | 9 cards, all states, JS heap peak 0.43 MB |
| replayer, `fixtures-500.json` | 500 entities, no stored dashboard | fallback of 4 cards, 450 rows, all states in 5 sequential batches, JS heap 1.48 MB (peak 1.50 MB) |
| replayer, `fixtures-too-large.json` | a 71.6 KB dashboard | the socket closes with 1009, and the page says the dashboard is too large; no reconnect loop |

![HA-lite on the simulator against the test instance](home-assistant-lite.png)

**What it costs on the device.**
- **Heap:** the 500-entity run peaks at 1.5 MB of JS heap. That fits the P4's shared budget. On the S3 it is over the 1 MB `js_heap` but under the room the shared budget gives (j2-design section 15). Dashboards of 10–50 entities are 0.4–0.6 MB.
- **Flash:** nothing in the firmware; the page lives on the HA host.

### B3, entities only

B3 is the fallback inside B2, as above. As a separate page it would add nothing.

### Constraints the design carries

- **Origin:** served by HA from `/config/www/eb/` (`/local/eb/`). Same-origin stays.
- **Token:** the refresh token lives only in device storage, after a login on the panel.
  - On a board without a `BlobStore`, `localStorage` lives in RAM and the user logs in after every reboot, so the HA panel boards need a store.
  - The token is stored as plain bytes, protected only by the account having no admin rights and logging in only from the local network (question 3).
- **Message size:** filtered, sequential subscriptions, as above. The dashboard and the registry are each bounded by one 64 KB message.
- **Touch:**
  - brightness sliders, `select` and `input_select` entities, climate set points and media volume need `eng-select-and-range-inputs`;
  - until it is done, brightness moves in ±10 % buttons, and the rest show their state only.
- **Device** (for `js-j2-on-device`, the firmware work):
  - **`.local` names:** ESP-IDF's resolver answers `homeassistant.local` only with the mDNS component and lwIP's mDNS hook (`CONFIG_LWIP_DNS_SUPPORT_MDNS_QUERIES`).
  - **WebSocket:** plain `ws:` over TCP with the chosen client.
  - **HTTPS installs:** `wss:` and certificate trust (a self-signed HA certificate) are further work.
  - **Storage:** a `BlobStore` on the board for `localStorage`.
  - **Scripts:** a `ScriptPolicy` that allows the HA origin.
- **Engine:** HA-lite builds and removes its login form, never toggling `hidden`, because of the panic below.

### Found while building: an engine panic

- **What happens:** hiding a subtree (`hidden = true`) that contains nodes a script created, after a tap, panics at `Option::unwrap()` on `None` in `blitz_dom::node::Node::absolute_position` (`node.rs:1801`, fork a4e354c7).
- **The path:** `resolve` → `damage::collect_bounds` → `damage::visual_rect` (core) → `absolute_position`.
- **Minimal repro:** the page below, a tap on the button, then 500 ms of ticks.

  ```html
  <section id=s><div id=f></div><button id=b style='width:200px;height:50px'>go</button></section>
  <script>const f=document.getElementById('f');const l=document.createElement('label');l.textContent='User';f.append(l);
  document.getElementById('b').addEventListener('click',()=>{setTimeout(()=>{document.getElementById('s').hidden=true;},50)});</script>
  ```

- **What does not panic:**
  - the same without the script-made `label`;
  - hiding synchronously inside the click handler;
  - hiding from a timer with no tap;
  - `remove()` instead of `hidden`.
- **Likely cause:** the damage pass asks for the position of a node that has no layout parent any more. That is a guess; it was not traced.
- **Not fixed here.** Proposed node `eng-defect-hidden-script-nodes-panic` (host lane).

## Owner questions

1. **Accept ADR 0016:** Route A is a dead end, and Home Assistant on the panel means HA-lite, a page we ship that HA serves. It supersedes ADR 0004's "Home Assistant only in remote mode", and J3 and J4 are dropped as the HA path.
   - *Recommendation: yes.* Route A's code alone does not fit any budget, and remote mode is ruled out.
2. **The 64 KB stream bound:** keep it, so a dashboard over about 370 cards (or a fallback over about 540 entities) gets a message, or make it a per-board limit and raise it on the P4 (for example 256 KB, out of the 1 MB margin).
   - *Recommendation: keep 64 KB for now.* A panel dashboard is small, and HA-lite says when one is not. Raise it per board if real dashboards hit it.
3. **The refresh token in the store as plain bytes.** Anyone with the panel's flash or SD card can act as the panel's HA user until the token is revoked.
   - *Recommendation: accept it, with a dedicated non-admin, local-only user* (the setup doc says so). Encrypt it later with the per-device secret the bytecode cache already plans (`Config::store_secret`, ADR 0011), if that lands.

## Chunks

| # | proposed node | chunk | lane | depends on | done when |
|---|---|---|---|---|---|
| 0 | `js-decide-ha-route` | owner: questions 1–3, ADR 0016 | owner | — | ADR 0016 accepted or changed |
| 1 | `js-ha-lite-corpus` | HA-lite as a corpus item in `embedded-browser-js` (`host/corpus_tests.rs`): log-in through the form, the three fixtures (taps, brightness, a view change, the 1009 message), a soak day (reconnects, a refresh token used at each connect), the S3 config; the `heap-cap` gate gets a 500-entity row | host | — | tests pass in CI; heap and flat counts as section 15's |
| 2 | `eng-defect-hidden-script-nodes-panic` | fix the panic above with the repro as a test (core or fork) | host | — | the repro passes; HA-lite may toggle `hidden` again |
| 3 | `js-ha-lite-cards` | the card types default dashboards use next: `heading`, `entity`, `glance`, `conditional` and `visibility`; sections layout (column spans); area-grouped fallback; the setup doc (install, user, cache-busting) | host | 1 | the new cards in the fixtures and the goldens |
| 4 | `js-ha-lite-on-device` | the P4 board: start URL and `ScriptPolicy` for the HA origin, `BlobStore` for `localStorage`, `.local` through mDNS, `ws:` through the client of `js-j2-on-device` | docker, then hardware | `js-j2-on-device`, 1 | in QEMU the page loads from a fixture server; on H1 hardware against a test HA |
| 5 | `js-ha-lite-sliders` | brightness slider, `select`/`input_select`, `input_number`, climate set point | host | `eng-select-and-range-inputs`, 1 | operable by touch in the simulator |

Chunks 1 and 2 can run in parallel. Chunk 3 follows 1; chunk 4 waits on the firmware's streams.

## Rerun

Route A, on the host (not CI), with a test instance only:

```sh
docker run -d --name eb-ha -p 18123:8123 -v <dir>:/config ghcr.io/home-assistant/home-assistant@sha256:24e541dd...   # configuration.yaml: default_config:, demo:
# onboard a test user (POST /api/onboarding/users), extract the frontend:
docker cp eb-ha:/usr/local/lib/python3.14/site-packages/hass_frontend <scratch>
cargo run --release -p js-spike --example ha_gate -- code <scratch>/hass_frontend <chunk list>      # x86_64
cargo build --release -p js-spike --example ha_gate --target wasm32-wasip1                          # 32-bit, run under Node: tools/js-spike/ha/wasi.mjs
node tools/js-spike/ha/chunks.mjs <url> <out> 20000                                                   # chunk list, from a headless Chrome on port 9333
cargo run --release -p js-spike --example ha_gate -- run <scratch>/hass_frontend tools/js-spike/ha/index-eb.html <fixtures from mk_fixtures.py>
docker rm -f eb-ha
```

Route B: `python testpages/js/ha-lite/gen_fixtures.py` writes the fixtures and prints each large reply against 64 KB. The harnesses that ran them are chunk 1's to commit.
