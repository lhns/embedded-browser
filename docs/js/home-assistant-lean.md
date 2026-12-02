# Home Assistant's frontend, lean build: one Lovelace view as one classic script

Follows [home-assistant-real.md](home-assistant-real.md) section 6 (the Cast-receiver model). Goal: a lean entrypoint for HA's own frontend, built reproducibly, and an answer to whether it can ship as **one classic (non-module) script**, which J2 can run without ES modules. Date: 2026-12-03.

**Inputs:** HA frontend `20261028.8`, the frontend of HA core 2026.11.3 (as in the previous doc). The same test setup: a fresh `eb-ha` container with `default_config:` and `demo:` (125 entities), removed afterwards. No real install was contacted, and no HA code, token or bundle is committed.

**Units:** MiB. QuickJS figures are 32-bit (wasm32-wasip1 under Node) unless marked x86_64.

## Short answer

- **Yes, one classic script works.** HA's own rspack config, with `output.module` off and `LimitChunkCountPlugin({ maxChunks: 1 })`, emits `embedded-panel.js`, a single classic script that `vm.Script` parses. It renders the stored dashboard's view in Chrome and in our QuickJS harness.
- **But one chunk is large, because every `import()` is inlined.** Card editors, map, charts, calendar, media and more-info dialogs, and the code editor are all reachable through lazy imports, so all of them land in the one file.

  | variant | JS (minified) | loaded for this view | executed (Chrome) | QuickJS code RAM, eager from bytecode | executed-only |
  |---|---|---|---|---|---|
  | **single** (default) | 10.82 MiB, 1 file (2.87 MiB gzip) | 10.82 MiB | 1.53 MiB (14.1 %), 4 138 of 17 104 functions | **25.94 MiB** (bytecode 11.93) | **5.49 MiB** (bytecode 2.35) |
  | split (HA's own splitting, classic JSONP chunks) | 12.15 MiB in 540 files; entry 2.57 MiB | 3.72 MiB in 24 files | 1.55 MiB (41.6 %) | 9.52 MiB (bytecode 4.40) | — |
  | stock app, home dashboard (previous doc, for reference) | — | 4.30 MiB in 125 modules | 1.78 MiB (41.5 %) | 10.90 MiB | 6.13 MiB |

- **What that means for the routes:** eager loading of the single file does not fit any ceiling. It is viable only with the lazy-instantiation fork (its executed-only figure, 5.49 MiB, is below the stock app's 6.13). Without that fork, the split build (9.52 MiB) or a pruned single file is needed (section 4).
- **What renders in the QuickJS harness** (the stored dashboard: one view, 8 cards): `hass` fills (125 states, config, services, English). All cards render: entities (5 rows), 2 buttons, 2 tiles, gauge, light, vertical stack, markdown, plus an error card for `custom:mini-graph-card` (no custom resources here, as expected). That is 437 elements and 100 shadow roots, with no sidebar or app shell.
- **Errors left:**
  - `ElementInternals` is missing: 15 "Element internals are not supported", and 10 `willValidate`/`validity` errors in form-associated controls' `connectedCallback`.
  - `getBBox` is missing: one `TypeError` in the gauge's `_rescaleSvg`.
  - **State icons stay empty:** the 9 `ha-state-icon` elements render no `ha-icon`, and no MDI icon pack is fetched. Chrome fetches 6 packs for the same view. The cause is not pinned; it is somewhere on the icon path (`frontend/get_icons` replies, then `ha-icon` and the packs).
  - Custom elements and shadow DOM are not among the failures: the stub DOM provides both, and so does the stock build. They stay engine walls on the device (previous doc, section 7).
- **Live data, Chrome:** about 5.6 MiB of JS objects, strings, shapes and closures, by the same buckets as the previous doc's 7.2. The page here is one view of 356 elements against the home dashboard's 1 190, so most of the saving is the smaller page, not the lean build. HassElement still builds the whole hass model.
- **Live data, QuickJS (upper bound, same method as the previous doc):** the page heap at the end is 88.3 MiB. Less the bundle compiled from source with the source kept (70.6; the harness keeps classic scripts unstripped too), the fixtures (7.4, all MDI packs included) and the stub nodes (about 0.7), that leaves **about 10 MiB**, against 13.7 for the stock home dashboard. It is the difference of two large figures, so it is rough.

## 1. The entrypoint (fork `lhns/ha-frontend`, branch `embedded-panel`)

- **Fork:** [lhns/ha-frontend](https://github.com/lhns/ha-frontend), a GitHub fork of `home-assistant/frontend`. Its Actions are disabled. Nothing is pushed or proposed upstream.
- **Branch and pin:** `embedded-panel` holds one commit on top of upstream's release tag `20261028.8`. The tag `embedded-panel-20261028.8` pins that commit. For a new HA release, rebase the commit onto the new frontend tag and tag it `embedded-panel-<frontend version>`. The frontend version is the build parameter, since the frontend is tied to core's version.
- **`embedded-panel/src/entrypoint.ts`** (about 190 lines with imports and styles): `ha-embedded-panel` extends `HassElement`, as the Cast receiver's `hc-main` does, and renders as `hc-lovelace` does. It:
  - connects with `getAuth` and `createConnection`, using the tokens stored in `localStorage` `hassTokens` (refresh token included). With no stored token it shows an error instead of redirecting to the login page;
  - loads the dashboard with `getLovelaceCollection` and stays subscribed to it. `?dashboard=<url_path>` picks the dashboard (default: the default dashboard). With no stored config it falls back to the `original-states` strategy, as Cast does;
  - generates strategy dashboards once `hass` has states, config and services;
  - loads the dashboard's resources (custom cards);
  - renders `hui-view-container`, `hui-view-background` and `hui-view` for one view (`?view=<path or index>`, default the first), with a stub `Lovelace` object (no edit mode). It follows `location-changed` for navigation within the dashboard.
- **Left out:** the Cast SDK, the launch screen, the sidebar, the app shell and router, and the panels. Dialogs that a card opens (more-info) still work through `HassElement`'s mixins.
- **`embedded-panel/rspack.config.cjs`:** `createRspackConfig` from HA's `build-scripts/rspack.cjs` with the modern target, plus:
  - `output.module: false` and JSONP chunk format;
  - Terser with `module: false`, since the output is a classic script;
  - `EMBEDDED_PANEL_CHUNKS=single` (default): `splitChunks` off and `maxChunks: 1`. `split` keeps HA's splitting;
  - `__STATIC_PATH__` set to `(globalThis.__HA_STATIC_PATH__ || "<base>static/")`, as the demo embed does.
- **`embedded-panel/build.mjs`:** runs HA's gulp tasks (`gen-icons-json`, `build-translations`, `build-locale-data`, `gen-licenses`) and then rspack. It writes `dist/` with:
  - `embedded-panel.js`, its source map, and three worker files that are loaded only on use (markdown, sort-filter, recorder);
  - `index.html`;
  - `static/` with translations, locale data and MDI icon packs;
  - `LICENSE.md` and `third-party-licenses.txt`.

  It builds English only, offline: `SKIP_FETCH_NIGHTLY_TRANSLATIONS`, so nightly Lokalise translations are not fetched.
- **Why the bundle carries its own `static/`:** HA serves translations and icons under content hashes of its own build. The English translation hash happens to match HA's (`en-0c0551af…`, the same source), but the icon packs and other locales would not. The default base is `/local/embedded-panel/`, i.e. `config/www/embedded-panel/` on the HA host, which is HA's own origin.
- **Typecheck:** a `tsc` run with HA's tsconfig, filtered for the new file, printed nothing. That filter would also hide a config failure, so treat it as weak evidence. The build itself only strips types (swc).

## 2. One script or a few chunks

- **One script:** works with no source change. The 10.82 MiB are minified; before minification it is 21.4 MiB, and the largest parts are:

  | origin | KiB (pre-minify) | reached through |
  |---|---|---|
  | `src/panels/lovelace` (cards, rows, features, editors, strategies) | 2 614 | the view and every card type's lazy import |
  | `echarts` + `zrender` + `src/resources/echarts` | 2 855 | history, statistics and energy cards |
  | `maplibre-gl`, `leaflet`, `@versatiles/style` | 2 248 | the map card |
  | `src/panels/config` | 1 315 | card editors (`getConfigElement`) |
  | `hls.js` | 926 | camera and media cards |
  | `fullcalendar` | 704 | the calendar card |
  | `@codemirror/*` and `src/resources/codemirror.ts` | about 1 050 | YAML editors |
  | `src/dialogs/more-info` | 403 | more-info dialogs |
  | `@formatjs/*` polyfills, `temporal-polyfill`, `@vvo/tzdb` | about 1 300 | `Intl` and dates |

- **A few chunks:** with HA's own splitting as classic JSONP chunks, this view loads 24 files (3.72 MiB). But JSONP loads chunks by inserting `<script>` elements, and neither the M0 stub DOM nor the J2 host runs inserted scripts (J2 runs parser-inserted classic scripts only). So the split build needs a chunk loader first:
  - either J2 runs inserted `<script src>`,
  - or a small rspack runtime that loads chunks through a host call over a local chunk store.

  The harness smoke test uses the single file. Run in the harness, the split build only sets `src` on the inserted chunk scripts, so `ha-embedded-panel` is never defined and the page stays at 8 elements. In J2 no code that runs inserted scripts was found.
- **The middle way, not built here:** one file with the lazy imports cut by a short list.
  - **What to cut:** card editors (`getConfigElement` / `getStubConfig`), the map, calendar, energy and media cards, and the code editor.
  - **How:** `NormalModuleReplacementPlugin` to empty modules, or a card allow-list in `create-element-base`.
  - **Expected effect:** that should bring the single file close to the split build's 3.7 MiB loaded set, with no loader.

## 3. Smoke test in the M0 harness

- **Inputs:** the single bundle, `tools/js-spike/ha/index-lean.html` (the `Event.detail` setter and the WebSocket constants of `index-trace.html`; tokens seeded; probe at 9.5 s) and fixtures from `mk_fixtures_lean.py`.
- **About the fixtures:** they take the WebSocket rows of the `ha-design` recording (the same 125-entity instance and frontend, with a `lovelace/config` of one 8-card view and a Climate view) and replace the HTTP rows with the build's own `static/` files. The recording is not committed: it holds HA's translations. The committed `testpages/js/home-assistant/fixtures.json` is only the auth stub. The lean entry never sends `frontend/get_system_data`, the home panel's gate in the previous doc, so this older recording covers it.
- **Result** (x86_64 and wasm32 agree):
  - The 11.3 MB script compiles in 2.5 s (x86_64) and runs in 0.2 s.
  - The panel connects, `hass` fills, and the view renders (see the short answer). The markdown card's `render_template` has no reply in the recording, so its text stays empty.
  - The page fetches the English translations and the five English locale-data files plus `add-all-tz.json`: QuickJS needs the `Intl` polyfills that Chrome does not.
  - It fetches no MDI icon packs, unlike Chrome: the state icons stay empty (short answer, errors left).
- **Chrome as ground truth:** the same `dist/`, served by the test instance from `/local/embedded-panel/`, with the same dashboard saved through `lovelace/config/save`, renders the same cards (`measure.mjs`, 1024x600, 25 s).
  - Text falls back to a serif font, since the page loads no Roboto; the panel has its own fonts.
  - `measure.mjs`'s toggle step looks for `<home-assistant>`, so only the render snapshot was taken for the lean page.
- **Errors left:** see the short answer. The `ElementInternals` and `getBBox` gaps are host APIs: days each in J2, as in the previous doc's walls.

## 4. What this changes in the previous doc's routes

- **Lean build plus the lazy fork (route 1):**
  - code: executed-only 5.49 MiB against the stock app's 6.13. Under the lazy fork (less 143 B for each of the 12 966 emptied functions) that is about 3.7 MiB against 4.38. The executed set is Chrome's, and QuickJS also runs the `Intl` polyfills: five locale files in the harness, one in Chrome. So the real figure is somewhat higher;
  - live data is about 10 MiB upper bound in QuickJS (5.6 floor in Chrome) for this 8-card view;
  - the page is about 1.5 MiB by the previous doc's weights (356 elements, 109 shadow roots, 452 CSS rules).

  The previous doc estimated 23 % less executed code. Measured, it is 14 % less (1.53 against 1.78 MiB). The view differs, so the comparison is not like for like.
- **Without the fork:** the single file is ruled out eagerly (25.9 MiB). The split build at 9.5 MiB eager, or a pruned single file, is the candidate. Both need either a chunk loader or pruning.
- **Recommendation:** the next measurement is the pruned single file (section 2), run in the harness and in Chrome. It needs no loader and no fork, so it decides whether route 1 needs the lazy fork at all.

## 5. Licence

- **The frontend is Apache-2.0** (`LICENSE.md` in the repository; `"license": "Apache-2.0"` in `package.json`). The repository has no `NOTICE` file of its own.
- **The build output carries:**
  - `LICENSE.md` (Apache-2.0);
  - `third-party-licenses.txt`, made by HA's own `gen-licenses` task. It holds every bundled package's licence and appends `echarts`' Apache-2.0 `NOTICE`, as §4(d) requires;
  - `embedded-panel.js.LICENSE.txt`, the licence comments Terser extracted.
- **Distributing the bundle** (on SD, on flash, or from HA's `/local/`) means shipping those three files with it.
- **Our changes** (the fork's `embedded-panel/` directory) are a modification under Apache-2.0 §4(b): the commit and the files' header comment state what they are. They stay in the public fork under Apache-2.0.
- **What this repository holds:** only the build script, the workflow and the harness page. They contain no HA code, and the bundle is never committed (CI uploads it as an artifact).

## Rebuild

- **Locally:** `scripts/ha-lean-build.sh`. It runs a throwaway `eb-ha-build` container (node 24.22.1, pinned by digest, which is the frontend's `.nvmrc`), clones `lhns/ha-frontend` at `embedded-panel-$HA_FRONTEND_VERSION`, checks that the ref is that frontend release, installs with `pnpm install --frozen-lockfile` and builds. It writes `out/ha-lean/`, prints the bundle's sha256 and removes the container.
  - `EMBEDDED_PANEL_CHUNKS=split` builds the split variant.
  - `EMBEDDED_PANEL_BASE` changes the served path.
  - A build takes about 15 minutes and 3 GB of disk in the container.
  - **Reproducible:** three builds gave the same `embedded-panel.js`, sha256 `f6f7a817…b1dd`: the development build, this script on Windows, and the workflow on GitHub's runner (3 minutes there).
- **In CI:** `.github/workflows/ha-lean.yml` runs the same script on manual dispatch (inputs: frontend version and chunks), and on pull requests that change the script or the workflow. It uploads `out/ha-lean/` as an artifact.
- **Harness and measurements** (`<s>` a scratch directory; MSYS_NO_PATHCONV=1 on Git Bash):

```sh
python -I tools/js-spike/ha/mk_fixtures_lean.py out/ha-lean <recorded fixtures.json> out/ha-lean/fx-lean.json
cargo run --release -p js-spike --example ha_gate -- run out/ha-lean tools/js-spike/ha/index-lean.html out/ha-lean/fx-lean.json
# 32-bit: build ha_gate/ha_real for wasm32-wasip1, then
node tools/js-spike/ha/wasi.mjs ha_gate.wasm out/ha-lean run /d /d/index-lean.html /d/fx-lean.json
# Chrome: copy out/ha-lean to the test instance's config/www/embedded-panel/, save the same dashboard, then
node tools/js-spike/ha/measure.mjs 9333 http://127.0.0.1:18123/local/embedded-panel/index.html <s>/out <s>/tok.json 25000
node tools/js-spike/ha/cov.mjs <s>/out/exec.json <s>/out/cov-render.json
```

- **`stub.mjs` and `ha_real code` take chunks under `frontend_latest/`:** for the executed-only figure, place `embedded-panel.js` there and rename the URL keys of `exec.json` to match.
