# Roadmap

Everything between the GENERATED markers is rebuilt from `roadmap/nodes.yaml`; edit that file, not the regions. Text outside the markers is kept.

## Legend

<!-- BEGIN GENERATED: legend -->
```mermaid
flowchart TB
    %% legend
    subgraph lg_g0["Done: colour is the rating"]
        direction LR
        lg_s0["✔ very successful"]
        lg_s1["✔ successful, or fixed"]
        lg_s2["✔ mixed"]
        lg_s3["✔ bad (regression)"]
        lg_s4["✔ done, not rated"]
    end
    subgraph lg_g1["Closed"]
        direction LR
        lg_s5["✖ dead end"]
        lg_s6["↷ superseded"]
    end
    subgraph lg_g2["Open: colour is the state"]
        direction LR
        lg_s7["▶ in progress"]
        lg_s8["⏳ built, waiting"]
        lg_s9["○ next"]
        lg_s10["⛔ blocked"]
        lg_s11["⏸ parked"]
        lg_s12>"⚠ open, never rated"]
    end
    subgraph lg_shape["Shape: kind"]
        direction LR
        lg_k0["○ feature"]
        lg_k1[/"○ experiment"/]
        lg_k2["○ tooling"]
        lg_k3>"⚠ defect"]
        lg_k4{{"○ owner-decision<br/>(open, not drawn)"}}
        lg_k5{{"✔ owner-decision<br/>(decided)"}}
    end
    subgraph lg_edge["Arrow (in the trees every arrow points down, forward in time)"]
        direction LR
        lg_e0a["prerequisite"]
        lg_e0b["depends on it"]
        lg_e1a["old design"]
        lg_e1b["replaced by"]
        lg_e2a["rated node"]
        lg_e2b["qualified by a later finding"]
    end
    lg_g0 ~~~ lg_g1 ~~~ lg_g2 ~~~ lg_shape ~~~ lg_edge
    lg_e0a --> lg_e0b
    lg_e1a -.-> lg_e1b
    lg_e2a -.-> lg_e2b
    linkStyle 6 stroke:#e69500,stroke-width:3px,stroke-dasharray:2 3
    classDef vsucc fill:#2e9e4f,stroke:#1b6b34,color:#fff
    classDef succ fill:#bfe8c8,stroke:#2e9e4f,color:#111
    classDef mixed fill:#ffd37a,stroke:#c98a00,color:#111
    classDef bad fill:#f28b82,stroke:#b3261e,color:#111
    classDef dead fill:#e6e6e6,stroke:#777,stroke-dasharray:5 5,color:#555
    classDef inprog fill:#a8cdf5,stroke:#1f6fc5,color:#111
    classDef next fill:#fff,stroke:#333,color:#111
    classDef blocked fill:#fff,stroke:#b3261e,stroke-dasharray:2 2,color:#111
    classDef parked fill:#f3f3f3,stroke:#999,color:#555
    classDef unrated fill:#fff,stroke:#333,stroke-dasharray:1 3,color:#111
    classDef gate fill:#d9c2f0,stroke:#7b3fb5,color:#111
    classDef decided fill:#ece0f7,stroke:#7b3fb5,stroke-dasharray:2 2,color:#111
    classDef finding fill:#ffe0b2,stroke:#d84315,stroke-width:2px,color:#111
    classDef waiting fill:#e3f2fd,stroke:#1f6fc5,stroke-dasharray:5 5,color:#111
    class lg_s0 vsucc
    class lg_s1 succ
    class lg_s2 mixed
    class lg_s3 bad
    class lg_s4 unrated
    class lg_s5,lg_s6 dead
    class lg_s7 inprog
    class lg_s8 waiting
    class lg_s9,lg_k0,lg_k1,lg_k2,lg_e0a,lg_e0b,lg_e1a,lg_e1b,lg_e2a,lg_e2b next
    class lg_s10 blocked
    class lg_s11 parked
    class lg_s12,lg_k3 finding
    class lg_k4 gate
    class lg_k5 decided
```

Owner calls are the purple shape. A decided owner call is drawn; an open one is not, and is listed under *Waiting on the owner*. The prefix on an overview box is its track. A prerequisite implied by a longer chain is not drawn; the node tables keep every edge.
<!-- END GENERATED: legend -->

## Ratings

<!-- BEGIN GENERATED: ratings -->
17 of 27 rated nodes are confirmed by the owner.

Not yet confirmed: `js-j2-bytecode-cache`, `js-j3-remote-mode`, `js-j4-auto-mode`, `js-lazy-header-trim`, `js-lazy-atoms`, `js-code-constants-flash`, `js-arena-block-placement`, `js-evict-by-pins`, `js-template-raw-share`, `js-missing-web-apis`.
<!-- END GENERATED: ratings -->

## Overview

<!-- BEGIN GENERATED: overview -->
```mermaid
flowchart TB
    subgraph bd_0["Week 48, 2026 (23-29 Nov)"]
        eng_std_only_esp_idf{{"eng · ✔ Target ESP-IDF<br/>std only"}}
        js_no_js_in_v1{{"js · ✔ No JavaScript<br/>in v1"}}
        plat_boards_p4_first{{"plat · ✔ ESP32-P4<br/>first, then S3"}}
        eng_m0_go_no_go{{"eng · ✔ Go or no-go on<br/>Blitz"}}
        eng_m1_render["eng · ✔ First render<br/>through the core"]
        plat_defect_s3_paint_crash>"plat · ✔ ESP32-S3<br/>crash in first paint"]
        eng_m1_touch_events_forms["eng · ✔ Touch, events<br/>and forms"]
        eng_m1_blobstore_http_cache["eng · ✔ Storage and<br/>HTTP cache"]
        js_engine_bakeoff[/"js · ✔ Rust JS engines<br/>against QuickJS"/]
        ci_gate_engine_and_device_heap["ci · ✔ Gate engine<br/>heap and device total"]
        plat_esp_adapters_s3_qemu["plat · ✔ Engine on the<br/>ESP32-S3 in QEMU"]
        eng_truncate_page["eng · ✔ Cut a too-<br/>large page short"]
    end
    subgraph bd_1["Week 49, 2026 (30 Nov - 6 Dec)"]
        js_engine_quickjs_ng{{"js · ✔ QuickJS-ng as<br/>the JS engine"}}
        js_decide_j2_design{{"js · ✔ Accept the<br/>page-script design"}}
        js_j2_script_hook["js · ✔ Script hook in<br/>the core"]
        js_j2_quickjs_host["js · ✔ QuickJS script<br/>host and size probe"]
        eng_raster_speed[/"eng · ✔ Faster<br/>drawing, same pixels"/]
        eng_net_safety["eng · ✔ Keep public<br/>pages off home devices"]
        plat_firmware_as_shipped[/"plat · ✔ Firmware<br/>sizes as they would<br/>ship"/]
        js_ha_real_measure[/"js · ✔ Home<br/>Assistant's real<br/>frontend measured"/]
        js_web_components["js · ✔ Custom elements<br/>and shadow shim"]
        js_modules["js · ✔ ES modules and<br/>inserted scripts"]
        eng_shadow_dom_upstream["eng · ✔ Shadow DOM in<br/>the engine"]
        js_lazy_functions["js · ✔ Lazy function<br/>bodies"]
        js_ha_fit_yardstick[/"js · ✔ Replayed Home<br/>Assistant yardstick"/]
        js_intl_native["js · ✔ Native Intl in<br/>the engine"]
        js_decide_generic_code_eviction{{"js · ✔ Evict code<br/>state generically"}}
        js_function_record["js · ✔ Function<br/>records for evicted<br/>code"]
        js_store["js · ✔ Compiled<br/>scripts in the store"]
        plat_one_storage_layer["plat · ✔ One storage<br/>layer, SD then flash"]
        js_decide_ha_general_features{{"js · ✔ Home Assistant<br/>through general<br/>features"}}
    end
    subgraph bd_2["Week 50, 2026 (7-13 Dec)"]
        js_arena_block_placement["js · ✖ Arena blocks<br/>fill fullest page<br/>first"]
        js_runtime_strings[/"js · ✔ Run-time<br/>strings in page memory"/]
        js_runtime_objects[/"js · ✔ Census of<br/>JavaScript objects"/]
        eng_show_svg_files["eng · ✔ Show SVG image<br/>files"]
        eng_measured_check_v2["eng · ✔ Measured check<br/>on engine bytes"]
    end
    subgraph bd_3["Week 52, 2026 (21-27 Dec)"]
        js_react_hydration["js · ✔ React hydration<br/>on real sites"]
    end
    subgraph bd_4["Later (blocked or parked)"]
        plat_h1_p4_gate[/"plat · ⛔ First test on<br/>an ESP32-P4 board"/]
        plat_h2_s3_gate[/"plat · ⛔ First test on<br/>an ESP32-S3 board"/]
        plat_m2_p4_firmware["plat · ⛔ Browser<br/>firmware for the<br/>ESP32-P4"]
        plat_m3_s3_firmware["plat · ⛔ Browser<br/>firmware for the<br/>ESP32-S3"]
        js_j2_minimal_dom_apis["js · ⛔ Scripts for<br/>small dashboard pages"]
    end
    eng_std_only_esp_idf ~~~ eng_m0_go_no_go
    js_no_js_in_v1 ~~~ eng_m0_go_no_go
    plat_boards_p4_first ~~~ eng_m0_go_no_go
    eng_m0_go_no_go ~~~ eng_m1_render
    eng_m0_go_no_go ~~~ plat_defect_s3_paint_crash
    eng_m1_render ~~~ eng_m1_touch_events_forms
    plat_defect_s3_paint_crash ~~~ eng_m1_touch_events_forms
    eng_m1_touch_events_forms ~~~ eng_m1_blobstore_http_cache
    eng_m1_touch_events_forms ~~~ js_engine_bakeoff
    eng_m1_touch_events_forms ~~~ ci_gate_engine_and_device_heap
    eng_m1_blobstore_http_cache ~~~ plat_esp_adapters_s3_qemu
    js_engine_bakeoff ~~~ eng_truncate_page
    ci_gate_engine_and_device_heap ~~~ eng_truncate_page
    plat_esp_adapters_s3_qemu ~~~ js_engine_quickjs_ng
    eng_truncate_page ~~~ js_decide_j2_design
    js_engine_quickjs_ng ~~~ js_j2_script_hook
    js_decide_j2_design ~~~ js_j2_script_hook
    js_j2_script_hook ~~~ js_j2_quickjs_host
    js_j2_script_hook ~~~ eng_raster_speed
    js_j2_script_hook ~~~ eng_net_safety
    js_j2_quickjs_host ~~~ plat_firmware_as_shipped
    eng_raster_speed ~~~ js_ha_real_measure
    eng_net_safety ~~~ js_web_components
    plat_firmware_as_shipped ~~~ js_modules
    js_ha_real_measure ~~~ eng_shadow_dom_upstream
    js_web_components ~~~ js_lazy_functions
    js_modules ~~~ js_ha_fit_yardstick
    eng_shadow_dom_upstream ~~~ js_intl_native
    js_lazy_functions ~~~ js_decide_generic_code_eviction
    js_ha_fit_yardstick ~~~ js_function_record
    js_intl_native ~~~ js_store
    js_decide_generic_code_eviction ~~~ js_store
    js_function_record ~~~ plat_one_storage_layer
    js_store ~~~ js_decide_ha_general_features
    plat_one_storage_layer ~~~ js_arena_block_placement
    js_decide_ha_general_features ~~~ js_runtime_strings
    js_decide_ha_general_features ~~~ js_runtime_objects
    js_arena_block_placement ~~~ eng_show_svg_files
    js_runtime_strings ~~~ eng_measured_check_v2
    js_runtime_objects ~~~ eng_measured_check_v2
    eng_show_svg_files ~~~ js_react_hydration
    eng_measured_check_v2 ~~~ js_react_hydration
    js_react_hydration ~~~ plat_h1_p4_gate
    js_react_hydration ~~~ plat_h2_s3_gate
    plat_h1_p4_gate ~~~ plat_m2_p4_firmware
    plat_h2_s3_gate ~~~ plat_m3_s3_firmware
    plat_h2_s3_gate ~~~ js_j2_minimal_dom_apis
    eng_m0_go_no_go --> eng_m1_render
    eng_m1_render --> eng_m1_touch_events_forms
    eng_m1_touch_events_forms --> eng_m1_blobstore_http_cache
    eng_m1_render --> plat_esp_adapters_s3_qemu
    plat_defect_s3_paint_crash --> plat_esp_adapters_s3_qemu
    js_engine_bakeoff --> js_engine_quickjs_ng
    js_decide_j2_design --> js_j2_script_hook
    js_j2_script_hook --> js_j2_quickjs_host
    js_ha_real_measure --> js_lazy_functions
    js_lazy_functions --> js_ha_fit_yardstick
    js_ha_real_measure --> js_intl_native
    js_lazy_functions --> js_store
    js_modules --> js_store
    js_store --> plat_one_storage_layer
    js_ha_real_measure --> js_decide_ha_general_features
    js_ha_fit_yardstick --> js_runtime_objects
    plat_h1_p4_gate --> plat_m2_p4_firmware
    eng_m1_touch_events_forms --> plat_m2_p4_firmware
    plat_h2_s3_gate --> plat_m3_s3_firmware
    eng_m1_touch_events_forms --> plat_m3_s3_firmware
    classDef vsucc fill:#2e9e4f,stroke:#1b6b34,color:#fff
    classDef succ fill:#bfe8c8,stroke:#2e9e4f,color:#111
    classDef mixed fill:#ffd37a,stroke:#c98a00,color:#111
    classDef bad fill:#f28b82,stroke:#b3261e,color:#111
    classDef dead fill:#e6e6e6,stroke:#777,stroke-dasharray:5 5,color:#555
    classDef inprog fill:#a8cdf5,stroke:#1f6fc5,color:#111
    classDef next fill:#fff,stroke:#333,color:#111
    classDef blocked fill:#fff,stroke:#b3261e,stroke-dasharray:2 2,color:#111
    classDef parked fill:#f3f3f3,stroke:#999,color:#555
    classDef unrated fill:#fff,stroke:#333,stroke-dasharray:1 3,color:#111
    classDef gate fill:#d9c2f0,stroke:#7b3fb5,color:#111
    classDef decided fill:#ece0f7,stroke:#7b3fb5,stroke-dasharray:2 2,color:#111
    classDef finding fill:#ffe0b2,stroke:#d84315,stroke-width:2px,color:#111
    classDef waiting fill:#e3f2fd,stroke:#1f6fc5,stroke-dasharray:5 5,color:#111
    class eng_std_only_esp_idf,js_no_js_in_v1,plat_boards_p4_first,eng_m0_go_no_go,js_engine_quickjs_ng,js_decide_j2_design,js_decide_ha_general_features,js_decide_generic_code_eviction decided
    class eng_m1_render,eng_m1_touch_events_forms,eng_m1_blobstore_http_cache,eng_shadow_dom_upstream,ci_gate_engine_and_device_heap,eng_truncate_page,eng_net_safety,plat_firmware_as_shipped,js_ha_real_measure,js_web_components,js_modules,js_lazy_functions,js_store,js_intl_native,js_ha_fit_yardstick,js_runtime_strings,plat_one_storage_layer,js_function_record,js_runtime_objects,eng_show_svg_files,js_react_hydration,eng_measured_check_v2 unrated
    class plat_h1_p4_gate,plat_h2_s3_gate,plat_m2_p4_firmware,plat_m3_s3_firmware,js_j2_minimal_dom_apis blocked
    class js_engine_bakeoff,js_j2_quickjs_host mixed
    class js_j2_script_hook,plat_defect_s3_paint_crash,plat_esp_adapters_s3_qemu,eng_raster_speed succ
    class js_arena_block_placement dead
```
<!-- END GENERATED: overview -->

## In plain words

<!-- BEGIN GENERATED: plain-words -->
| title | status | in plain words |
|---|---|---|
| Target ESP-IDF std only | ✔ done · n/a | All Servo parts need std, so the engine runs on ESP-IDF std boards only; no_std chips are out. |
| Go or no-go on Blitz | ✔ done · n/a | The owner chose go with Blitz: it builds for the P4 with two shallow shims, the image is 6.3 MiB and peak heap is at most 10.5 MB. |
| First render through the core | ✔ done · unrated | The core library and the PC simulator load and draw the test pages, redrawing only what changed, within the memory budget. |
| Touch, events and forms | ✔ done · unrated | Tapping the screen follows links, presses buttons and focuses form fields; the simulator turns mouse clicks into taps. |
| Storage and HTTP cache | ✔ done · unrated | Pages and their files are kept on storage, so a repeated visit or the back button needs no network. |
| Compare renders with real browsers | ○ next | The owner compares our rendering with a real browser and signs off. |
| Touch-operable selects and sliders | ○ next | Let a finger open a drop-down list and pick an option, and drag a slider; Blitz cannot operate either today. |
| Shadow DOM in the engine | ✔ done · unrated | Real shadow DOM in the engine (Blitz fork, behind a feature flag), so web components keep their own styles and slots instead of the light-DOM shim; merged, with the Blitz pin at 8e7c0e3f. |
| Fork fix for 64-bit atomics | ⏸ parked | blitz-dom and anyrender use 64-bit atomics everywhere; patching our own fork of them would let us drop the custom target specs. |
| Fork fix for font file mapping | ⏸ parked | The font library maps font files into memory, which ESP-IDF can't do; we swap in a stand-in that reads them instead. |
| Cut a too-large page short | ✔ done · unrated | A page that is too big for the device's memory is now shown from its start and ends with a note saying it was cut short, instead of being refused or crashing. |
| Lay out text near the screen | ⏸ parked | Keep the full text layout only for paragraphs near the screen, so memory follows the screen size rather than the page length and long articles can be shown whole. |
| Measure real bytes at the cut | ⏸ parked | Cut a too-large page by the memory it really uses rather than by an estimate from counts, which over-predicts Wikipedia pages by 0.8–2.8 MB and so cuts them shorter than needed. |
| Faster drawing, same pixels | ✔ done · successful | Find where the time of drawing a screen goes and remove the waste without changing a single pixel, so the first paint, a tap highlight and dragging get faster on the P4. |
| Photo page in P4 speed suite | ○ next | Measure how long decoding photos takes on the P4 emulator. |
| Decode images off the DOM thread | ⏸ parked | If decoding a photo stalls the screen for too long, decode it on another task. |
| Parse pages while downloading | ⏸ parked | Start reading a page before it has fully downloaded, and stop the download once enough is read. |
| Keep public pages off home devices | ✔ done · unrated | A public website shown on the panel can no longer make it send requests to devices on the home network, or read files on the SD card. |
| Treat split-DNS home names as local | ⏸ parked | Let a page on a public-looking name that points into the home network reach its own devices. |
| Home Assistant layout gaps | ○ next | Fix how Home Assistant's dashboard is laid out: sections that should be two columns and dialogs that should be centred. |
| Refit the bare-box layout weights | ○ next | Most of what Home Assistant is still estimated above its bytes is in the per-box layout weights; bring them closer to measured bytes. |
| Blitz double-click uses the wall clock | ⚠ open | Blitz decides whether two taps are a double tap with the real clock, not the engine's test clock, so double taps cannot be tested the same way every time. |
| Double tap in a password field | ○ next | Check whether a double tap in a masked password field selects one bullet instead of the whole field. |
| Show AVIF images | ⏸ parked | AVIF pictures are common on modern sites but their decoders are large, so the flash cost comes first. |
| Estimate too low on some pages | ⚠ open | A larger test found some pages whose real memory use is above the estimate. |
| Show SVG image files | ✔ done · unrated | An img tag pointing at an .svg file now shows on the desktop and in the simulator; the boards keep it off, with the flash cost measured. |
| Measured check on engine bytes | ✔ done · unrated | The measured check counts the engine's own allocations instead of reading the whole heap, so other tasks' bytes cannot confuse it. |
| ESP32-P4 first, then S3 | ✔ done · n/a | The ESP32-P4 boards come first, then the two ESP32-S3 boards. |
| First test on an ESP32-P4 board | ⛔ blocked | Once a P4 board arrives, flash the hello firmware and measure real speed. |
| First test on an ESP32-S3 board | ⛔ blocked | Once an S3 board arrives, check that atomics in external memory work and repeat the speed tests. |
| Browser firmware for the ESP32-P4 | ⛔ blocked | Browser firmware for the ESP32-P4 board with display, touch, Wi-Fi and HTTPS. |
| Browser firmware for the ESP32-S3 | ⛔ blocked | Browser firmware for the two ESP32-S3 boards. |
| ESP32-S3 crash in first paint | ✔ fixed | The S3 crashed in the first paint because of a compiler bug triggered by 32- and 64-byte aligned SIMD types; our fearless_simd fork caps them at 16 and the S3 QEMU run now finishes with the host's checksum. |
| Engine on the ESP32-S3 in QEMU | ✔ done · successful | The real browser engine now runs on an emulated ESP32-S3 and draws a test page on the emulated screen, loaded from flash or fetched over the emulated network; CI checks the screenshot. |
| P4 malloc threshold on hardware | ⛔ blocked | In the emulator the P4 firmware ran out of its small fast memory on the largest test page; check on a real board whether that happens too, and if so put small allocations in PSRAM as the S3 firmware does. |
| Unexplained 64 MB allocation abort | ⚠ open | One local run of the ESP32-P4 emulator aborted on a 64 MB memory request during the drawing-speed work, and nobody knows yet what asked for it. |
| E-paper estimates on S3 emulator | ○ next | Speed and memory estimates for e-paper on the ESP32-S3, measured in the emulator. |
| FastEPD driver and PaperS3 firmware | ⛔ blocked | The real e-paper driver for the M5Stack PaperS3 and its board firmware. |
| Sleep for e-paper dashboards | ⛔ blocked | Battery dashboards sleep between updates and wake on a timer or button. |
| First test on an e-paper board | ⏸ parked | Measure real refresh times, ghosting, grey levels and battery life on a PaperS3. |
| Verify SPI display path on hardware | ⛔ blocked | On a real SPI display, check the transfer-finished signal, the timeout and the recovery path. |
| Firmware sizes as they would ship | ✔ done · unrated | Builds the P4 and S3 firmware the way it would ship (Wi-Fi, TLS, certificates), shows from the linker map where flash goes, and runs HTTPS in both emulators. Both real images were over the old 8 MiB target. |
| P4 TLS uses internal RAM | ⚠ open | Each HTTPS fetch on the P4 takes about 17 KB of the scarce internal RAM, against 2 KB on the S3, and nobody knows why. |
| PSRAM ceiling on a real P4 | ⛔ blocked | Measure how much PSRAM is really free on a P4 board; the 29.6 MiB figure is an estimate and Home Assistant's frontend needs about 53-55 MB. |
| Boot the real firmware | ⛔ blocked | Boot the full firmware (Wi-Fi, HTTPS, display, touch) on a real board for the first time. |
| Compiled-code store on the P4 | ⛔ blocked | The Home Assistant memory plan assumes compiled code is kept in a store of at least 7.3 MB; the layered store that uses the SD card, else flash, is built and merged, and what is left needs a real P4 board. |
| One storage layer, SD then flash | ✔ done · unrated | Everything the browser keeps (page cache, compiled code, saved page data) goes on the SD card when one is there and in flash otherwise, through one layer, so the rest of the browser does not care which. |
| Sharp text on HiDPI screens | ⏸ parked | Text on desktop screens scaled to 125-200 % stays blurry; sharp text needs a display scale in the core. |
| Write cache in the background | ○ next | Cache writes move off the page thread so pages do not wait on the disk. |
| No JavaScript in v1 | ✔ done · n/a | Version 1 renders pages without running scripts; JavaScript is a parallel track. |
| Rust JS engines against QuickJS | ✔ done · mixed | The owner would rather run a JavaScript engine written in Rust, so current Rust engines were compared with QuickJS-ng before J1 starts. |
| QuickJS-ng as the JS engine | ✔ done · n/a | The owner chose QuickJS-ng, written in C, as the on-device JavaScript engine, because no Rust engine passed the bake-off; everything around it is Rust, behind a small engine interface so a Rust engine such as ViperJS can replace it later. |
| QuickJS on the P4 board | ⛔ blocked | Check that the QuickJS-ng JavaScript engine fits and runs fast enough on the P4. The owner prefers a Rust engine, but none passed the bake-off, so J1 uses QuickJS-ng with the rest in Rust. |
| Measure garbage-collection pauses on P4 | ⛔ blocked | Time how long the script engine pauses to clean up a large heap on the real P4, and limit how much memory scripts may take only if that pause is too long. |
| Accept the page-script design | ✔ done · n/a | The owner accepted the design for running page scripts on the device, with scripts on for every site by default. |
| Script hook in the core | ✔ done · successful ⚠ | Give the engine a place to plug a script engine in: it hands scripts to it in order and lets it read and change the page. |
| QuickJS script host and size probe | ✔ done · mixed | Run page scripts in QuickJS through the new hook, with timers and limits, and measure what bindings cost in S3 flash and how much stack the engine thread needs. |
| P4 script speed and soak | ⛔ blocked | On a real P4, check that a tap shows its result fast enough and that script pages run a day without leaking. |
| Scripts for small dashboard pages | ⛔ blocked | Give scripts a small DOM and the web calls small dashboards use. |
| ESPHome log handler time on P4 | ⛔ blocked | Check in the P4 emulator whether ESPHome's log handler stays under the 200 ms callback limit when its log is full. |
| Home Assistant's real frontend measured | ✔ done · unrated | Measured how much memory and time Home Assistant's own frontend needs in QuickJS, to see whether the panel could run it. |
| Custom elements and shadow shim | ✔ done · unrated | Scripts can define their own page elements (custom elements), walk the page with a tree walker, and use a light-DOM stand-in for shadow DOM. |
| ES modules and inserted scripts | ✔ done · unrated | Pages can use script type=module with import and export, dynamic import(), and scripts that other scripts insert. |
| Lazy function bodies | ✔ done · unrated | QuickJS keeps a function's compiled body out of memory until the first call, and can drop it again, which saves most of the script memory of big sites. |
| Home Assistant through general features | ✔ done · n/a | The owner decided there is nothing Home Assistant-specific in the browser or the firmware: the panel opens HA's own URL and HA's stock frontend is supported through general browser features. Remote mode is out. |
| Compiled scripts in the store | ✔ done · unrated | Scripts of 2 KiB or more compile once, are kept on SD or flash with integrity checks, and later loads and lazy function bodies read from the store instead of RAM. |
| Script store on an SD board | ⛔ blocked | Mount an SD card on a board that has a slot and measure card read and write times for the script store. |
| Store load times on the P4 | ⛔ blocked | Measure on P4 hardware how much faster a page loads when its compiled scripts are already stored. |
| Lazy loading time on the P4 | ○ next | Count instructions in the P4 emulator to see what lazy loading costs in time on the device. |
| Home Assistant's frontend fits the P4 | ▶ in progress | Make Home Assistant's own unmodified frontend run on the panel through general browser features; today it renders in the simulator but needs about twice the memory the P4 has. |
| Native Intl in the engine | ✔ done · unrated | Date, number, list and time-zone formatting (Intl) now comes from native code, English first, instead of a script polyfill that costs about 18 MB of memory on Home Assistant; merged. |
| Script stack overflow on host build | ⚠ open | The 256 KB script stack overflowed while running Home Assistant's frontend on the host build, so the P4 may need a bigger one. |
| Replayed Home Assistant yardstick | ✔ done · unrated | A repeatable way to measure Home Assistant's memory on the panel: its frontend is recorded once and replayed in the real browser under a counting allocator, then each memory-saving method is priced alone and combined. |
| Trim the native Intl flash size | ○ next | Cut the native Intl's firmware size if the 12 MiB flash budget needs the room. |
| Native Intl on the ESP32-S3 | ○ next | Turn on native Intl on the S3 board too, which has an opt-in feature that was never compiled. |
| Element getAnimations for scripts | ○ next | Give elements the getAnimations call that UI libraries use to wait for animations to finish. |
| ListFormat parts with huge lists | ○ next | ListFormat.formatToParts on a list of 100,000 items builds 200,000 script objects, far more memory than format() needs. |
| Long number text rounds as float | ○ next | Very long number strings (over the digit caps) are formatted from a rounded float instead of exactly. |
| Arena blocks fill fullest page first | ✖ dead end | Tried placing each new small block in the fullest page of its size class; it changed nothing on Home Assistant or the JavaScript corpus, because the free slots appear after the last allocation. |
| Run-time strings in page memory | ✔ done · unrated | Pages create text strings while they run; this found what they are, then shrank them in three ways. |
| Evict code state generically | ✔ done · n/a | The owner asked for one general rule for what code state leaves memory, a stub and a record, instead of a separate fix for each item. |
| Function records for evicted code | ✔ done · unrated | The generic mechanism is built: an evicted function keeps a small stub in memory and the rest in a record in the store, read back when it is called. Chunk 2 is parked; chunk 3 is built but off by default. |
| Sweep old compiled code at start | ⏸ parked | After a firmware update, compiled code from the old build can stay on flash and crowd out newer code. |
| Census of JavaScript objects | ✔ done · unrated | Pages create many small objects while they run; this counted what they cost, then shrank each object and dropped empty property arrays. |
| Remaining object memory designs | ⏸ parked | Four further ways to shrink object memory were ranked and parked because each saves little or costs speed. |
| React hydration on real sites | ✔ done · unrated | React-built sites keep their server-rendered page instead of throwing it away and drawing it again. |
| React hydration time on the P4 | ⛔ blocked | Measure how long a React news page takes to start up on the P4 and how much script stack it needs. |
| Gate engine heap and device total | ✔ done · unrated | The memory check now reports two numbers per page: the engine alone, and the whole device including the scroll cache after scrolling and opening a second page, each with its own limit. |
| Faster self-hosted CI runner | ⏸ parked | Make the self-hosted runner as fast as GitHub's so the repository variable can be flipped. |
| Flaky HTTPS check in P4 emulator | ⚠ open | One check in the P4 emulator sometimes fails to fetch an HTTPS page, then passes on rerun, which slows every merge. |
<!-- END GENERATED: plain-words -->

## Ready now

<!-- BEGIN GENERATED: ready-now -->
**host**

- `eng-select-and-range-inputs`: Touch-operable selects and sliders
- `js-defect-p4-js-stack`: Script stack overflow on host build
- `js-intl-flash-trim`: Trim the native Intl flash size
- `js-get-animations`: Element getAnimations for scripts
- `eng-ha-layout-gaps`: Home Assistant layout gaps
- `eng-box-weight-refit`: Refit the bare-box layout weights
- `js-intl-listformat-parts`: ListFormat parts with huge lists
- `js-intl-capped-number-precision`: Long number text rounds as float
- `eng-defect-blitz-click-wall-clock`: Blitz double-click uses the wall clock
- `eng-exp-password-double-tap`: Double tap in a password field
- `plat-write-cache-background`: Write cache in the background

**docker**

- `plat-defect-p4-qemu-alloc-abort`: Unexplained 64 MB allocation abort
- `plat-epd-e5-s3-qemu`: E-paper estimates on S3 emulator
- `eng-image-b1c-photo-speed`: Photo page in P4 speed suite
- `plat-defect-p4-tls-internal-ram`: P4 TLS uses internal RAM
- `js-lazy-p4-time`: Lazy loading time on the P4
- `js-intl-s3`: Native Intl on the ESP32-S3
- `ci-defect-flaky-https-p4-qemu`: Flaky HTTPS check in P4 emulator
<!-- END GENERATED: ready-now -->

## Running

<!-- BEGIN GENERATED: running -->
**host**

- `js-ha-real-fit`: Home Assistant's frontend fits the P4
<!-- END GENERATED: running -->

## Built, waiting

<!-- BEGIN GENERATED: built-waiting -->
_None._
<!-- END GENERATED: built-waiting -->

## Waiting on the owner

<!-- BEGIN GENERATED: waiting-on-owner -->
- `eng-m1-side-by-side-review`: Compare renders with real browsers
<!-- END GENERATED: waiting-on-owner -->

## Timeline

<!-- BEGIN GENERATED: timeline -->
[The timeline](roadmap/timeline.md) shows every dated node as a bar from its start to its end.

Generated on 2027-01-02.
<!-- END GENERATED: timeline -->

## Done, by month

<!-- BEGIN GENERATED: done-by-month -->
<details><summary><b>Jan 2027</b>: 3 done</summary>

- `js-defect-meter-tlsf-undercount`: Memory meter misses TLSF headers (✔ fixed). On the device the allocator adds 4 bytes per block and strands a few more that the memory meter does not count, so the meter under-reports.
- `js-shadow-ledger-refit`: Refit the page memory ledger (✔ done · unrated). Re-measure the weights the engine uses to estimate page memory once shadow DOM replaces the shim, including how page style sheets and shadow selectors are priced.
- `js-ha-overcharge-refit`: Refit HA's hidden and script charges (✔ done · unrated). Home Assistant's page is estimated 1.6 MB above what it holds, outside its style sheets; bring those charges closer to their bytes.

</details>

<details><summary><b>Dec 2026</b>: 129 done, 7 abandoned</summary>

- `doc-repo-cleanup-2026-12`: Repo cleanup, first pass (✔ done · unrated). A review-and-fix pass over the repo: unused files checked, docs brought up to date, the ESP network code's unsafe parts audited and several network bugs fixed.
- `eng-cookie-psl-table`: Compact public suffix table (✔ done · unrated). A site can no longer set a cookie for a whole registry such as co.uk or github.io, on every board, at a flash cost the S3 with JS can afford.
- `eng-cookie-public-suffix-list`: Public suffix list for cookies (✔ done · n/a). Stop a site from setting a cookie for a whole registry like co.uk or github.io; the exact list costs more flash than the S3 build with JS has left.
- `eng-decide-shadow-shortcut`: Shadow shortcut: accept one-step pixel changes (✔ done · n/a). The owner chose to draw box shadows faster even though, rarely, a pixel comes out one colour step different.
- `eng-defect-decode-error-stale`: Bad encoding gets a stale copy (✔ fixed). When a server sends a body the browser can't decompress, the cache shows the saved copy as if the network were down.
- `eng-defect-form-attribute`: Form attribute controls are ignored (✔ fixed). Fields and buttons tied to a form with the form attribute, from outside it, are ignored by Enter and by submit.
- `eng-defect-image-undercharge`: Images charged half their memory (✔ fixed). A picture costs the browser about twice the memory it was counted for, so photo-heavy pages came close to the P4 memory limit.
- `eng-defect-s3-page-heap-over-tier`: S3 pages exceed 4 MB tier (✔ fixed). On the ESP32-S3 some pages used more than the 4 MB of memory the S3 is planned for, and the memory check did not notice.
- `eng-defect-sim-eventsource-close`: Closed SimNet EventSource keeps thread (✔ fixed). A closed event stream in the PC simulator keeps its thread waiting until the server sends something.
- `eng-design-streaming-images`: Design: stream parsing, smaller image decodes (✔ done · unrated). Design how to parse a page while it is still downloading, and how to decode images straight to the size they are shown at, to save memory and time.
- `eng-paint-fidelity-effects`: Paint fidelity rules and faster effects (✔ done · unrated). Write down when drawing must stay pixel-exact, when a change too small to see is fine and when a visible change needs the owner, then measure and speed up blur, opacity and transitions under those rules.
- `eng-raster-speed`: Faster drawing, same pixels (✔ done · successful). Find where the time of drawing a screen goes and remove the waste without changing a single pixel, so the first paint, a tap highlight and dragging get faster on the P4.
- `js-decide-j2-design`: Accept the page-script design (✔ done · n/a). The owner accepted the design for running page scripts on the device, with scripts on for every site by default.
- `js-decide-j2-s3-flash`: Make room for scripts on S3 (✔ done · n/a). Decide what makes room on the S3 for the page-script features, since they do not fit its 8 MiB as designed.
- `js-decide-j2-s3-fonts`: Choose the S3's font coverage (✔ done · n/a). Decide which alphabets the S3 boards can show, since smaller fonts are what makes the page-script features fit.
- `js-defect-j2-hook-review`: Script hook review gaps (✔ fixed). A review of the script hook found ways for page scripts to use more memory than the page is allowed, and a few rules that were only half enforced.
- `js-j2-net-streams`: Streaming connections on the network seam (✔ done · unrated). Let the network seam keep a connection open, for live updates over WebSocket and EventSource, and support more HTTP methods.
- `js-j2-network-apis`: Network APIs for scripts (✔ done · unrated). Let scripts make web requests and hold live connections: XMLHttpRequest, fetch, WebSocket and EventSource.
- `js-j2-quickjs-host`: QuickJS script host and size probe (✔ done · mixed). Run page scripts in QuickJS through the new hook, with timers and limits, and measure what bindings cost in S3 flash and how much stack the engine thread needs.
- `js-j2-script-hook`: Script hook in the core (✔ done · successful). Give the engine a place to plug a script engine in: it hands scripts to it in order and lets it read and change the page.
- `js-lean-bindings`: Table-driven bindings for the S3 (✔ done · unrated). Make each script-visible property and method cost far less flash, so more of the script features fit on the S3.
- `js-shared-budget`: Page and scripts share one budget (✔ done · unrated). Let the page and its scripts draw on one memory budget, instead of holding a fixed 1.5 MB back for scripts once the page has been cut to fit.
- `plat-defect-esp-panel-unsafe-new`: ESP panel constructor should be unsafe (✔ fixed). The ESP display adapter takes a raw handle in a function marked safe.
- `plat-design-epaper`: Design: e-paper panel support (✔ done · unrated). Design how the browser drives e-paper displays, which have few grey levels and refresh slowly, alongside the colour LCDs.
- `plat-s3-font-subset`: Smaller font set on the ESP32-S3 (✔ done · unrated). Ship the ESP32-S3 with fonts cut down to Latin, Greek, Cyrillic and common symbols, so the page-script features fit in its flash.
- `eng-engine-split`: Split the engine file into modules (✔ done · unrated). Split the engine's largest source file into load, cut, input, render and host modules, moving code without changing it.
- `eng-image-b1a-jpeg-decoder`: jpeg-decoder replaces zune-jpeg (✔ done · unrated). Switch JPEG decoding to a decoder that can shrink pictures while decoding, and let the layout keep a picture's real size when it is drawn smaller.
- `eng-image-b1b-scaled-decode`: Decode images at display size (✔ done · unrated). Large photos are decoded at a half, quarter or eighth of their size, so they show instead of becoming grey boxes.
- `eng-net-safety`: Keep public pages off home devices (✔ done · unrated). A public website shown on the panel can no longer make it send requests to devices on the home network, or read files on the SD card.
- `eng-stream-a1-cut-instead-of-refuse`: Cut big pages, do not refuse (✔ done · unrated). A page larger than the size limit shows its first part with a note, instead of an error page.
- `js-defect-esphome-log-stop`: ESPHome v1's log stops the page (✔ fixed). ESPHome's page appends every log line to one element; after about six hours its scripts are stopped and the page stops following the device, where the design says the log should just stop growing.
- `js-defect-node-flood-slab`: Script node floods passed the cap (✔ fixed). Scripts could create so many page elements that memory ran out; now the number of elements is capped.
- `js-j2-corpus-soak`: Corpus pages and a simulated day (✔ done · unrated). Check that the dashboard, Tasmota, ESPHome and htmx pages work on the host, and that a simulated 24 hours of each leaks nothing.
- `js-j2-dom-bindings`: DOM bindings and events for scripts (✔ done · unrated). Let scripts find, read and change page elements and react to taps and input, with each element keeping one identity.
- `plat-defect-esp-spi-bounce`: SPI panels reuse a busy buffer (✔ fixed). On SPI and I80 displays the transfer buffer is reused before the previous transfer finished.
- `plat-epd-e1-pixel-format`: Pixel formats beyond RGB565 (✔ done · unrated). The browser can draw into grey and black-and-white pixels as well as colour, so e-paper screens can be supported.
- `plat-epd-e2-refresh-model`: Panel backends and refresh policy (✔ done · unrated). Screens get a common driver interface that knows partial and full refreshes, and the browser picks the right one.
- `plat-epd-e3-page-flip`: Page flipping instead of dragging (✔ done · unrated). On e-paper a swipe turns the page by a screen instead of scrolling smoothly.
- `plat-epd-e4-sim-panel`: E-paper mode in the simulator (✔ done · unrated). The PC simulator can pretend to be an e-paper screen, with slow refreshes and ghosting, so e-paper can be tested without a board.
- `plat-espnet-block-private`: Block private addresses in EspNet (✔ done · unrated). On the device, public pages may not connect to home-network addresses, checked after the name is resolved.
- `doc-decide-english-first`: English first (✔ done · n/a). The owner chose English first for dates, numbers and texts: the browser's own formatting and texts are English, and other languages come later.
- `eng-defect-damage-hidden-panic`: Hiding script-made nodes panicked (✔ fixed). Hiding a part of the page that scripts had filled, after a tap, crashed the engine and rebooted the device.
- `eng-defect-password-in-clear`: Password fields show their text (✔ fixed). A password field drew what was typed in clear on every site; it should show bullets and not allow copying.
  - Flaky password-bullets test on Windows CI: compare full redraws (2026-12-03)
- `eng-svg-blitz-measured`: SVG through Blitz, measured (✔ done · unrated). Measured what Blitz's own SVG support (usvg) costs on the board; it draws icons but is too big, so no board enables it.
- `eng-svg-path-icons`: SVG path icons (✔ done · unrated). Simple inline SVG icons (path shapes), which web apps use for every icon, now draw through a small painter in the Blitz fork instead of showing blank.
- `js-decide-ha-general-features`: Home Assistant through general features (✔ done · n/a). The owner decided there is nothing Home Assistant-specific in the browser or the firmware: the panel opens HA's own URL and HA's stock frontend is supported through general browser features. Remote mode is out.
- `js-decide-memory-margin`: Build both memory savings (✔ done · n/a). The owner decided to build both remaining memory savings, for every site, to get a real margin under about 24 MB for Home Assistant.
- `js-decide-slow-big-sites`: Slow big sites are acceptable (✔ done · n/a). The owner accepted that big sites load slowly, so lazy function bodies are built and compiled scripts of any site may be stored on SD or flash.
- `js-decide-time-zone-rules`: Current-rules time zones (✔ done · n/a). The owner accepted that dates before a zone's last rule change may be slightly off, so the browser carries one compact table of current zone rules.
- `js-decide-user-agent`: Look like Chrome (✔ done · n/a). The owner decided the browser identifies itself like Chrome, because sites such as Home Assistant serve an old build to an unknown browser.
- `js-ha-fit-yardstick`: Replayed Home Assistant yardstick (✔ done · unrated). A repeatable way to measure Home Assistant's memory on the panel: its frontend is recorded once and replayed in the real browser under a counting allocator, then each memory-saving method is priced alone and combined.
- `js-ha-real-census`: Home Assistant memory census (✔ done · unrated). Measured where the rest of Home Assistant's memory goes: the Intl polyfills, the plain data and what QuickJS writes into strings, atoms and bytecode.
- `js-ha-real-measure`: Home Assistant's real frontend measured (✔ done · unrated). Measured how much memory and time Home Assistant's own frontend needs in QuickJS, to see whether the panel could run it.
- `js-j2-bytecode-cache`: Cache compiled scripts on storage (↷ superseded). Keep compiled scripts on the SD card so pages load faster.
- `js-j3-remote-mode`: Remote browser mode (↷ superseded). Show Home Assistant by streaming a real browser running on a server. This bypasses our renderer.
- `js-j4-auto-mode`: Automatic local or remote mode (↷ superseded). Pick local or remote rendering for each site automatically.
- `js-lazy-functions`: Lazy function bodies (✔ done · unrated). QuickJS keeps a function's compiled body out of memory until the first call, and can drop it again, which saves most of the script memory of big sites.
- `js-modules`: ES modules and inserted scripts (✔ done · unrated). Pages can use script type=module with import and export, dynamic import(), and scripts that other scripts insert.
- `js-store`: Compiled scripts in the store (✔ done · unrated). Scripts of 2 KiB or more compile once, are kept on SD or flash with integrity checks, and later loads and lazy function bodies read from the store instead of RAM.
- `js-time-limits-per-board`: Script time limits per board (✔ done · unrated). Give each board its own limits on how long scripts may compile and run, instead of one default.
- `js-user-agent`: Chrome-like user agent (✔ done · unrated). Every request and navigator.userAgent carry one Chrome-like string with the browser's name at the end.
  - Default agent bumped to Chrome/140: HA 2026.11 serves its ES5 build to Chrome/130 (2026-12-03)
- `js-web-components`: Custom elements and shadow shim (✔ done · unrated). Scripts can define their own page elements (custom elements), walk the page with a tree walker, and use a light-DOM stand-in for shadow DOM.
- `plat-decide-flash-budget`: Flash budget of 12 MiB (✔ done · n/a). The owner set the firmware size budget to 12 MiB for every image on both boards.
- `plat-firmware-as-shipped`: Firmware sizes as they would ship (✔ done · unrated). Builds the P4 and S3 firmware the way it would ship (Wi-Fi, TLS, certificates), shows from the linker map where flash goes, and runs HTTPS in both emulators. Both real images were over the old 8 MiB target.
- `ci-decide-fork-pr-approval`: Approve outside contributors' CI runs (✔ done · n/a). The owner decided that pull requests from outside contributors' forks need approval before CI runs.
- `ci-js-reload-speed-gate`: Store reload speed test (✔ done · unrated). A speed test for reading a function body back from the store, so later work that evicts more code can be checked against the time it costs.
- `eng-cut-into-shadow-trees`: Cut descends into shadow trees (✔ done · unrated). When a page is over its memory budget the cut now trims inside a custom element's hidden tree at any depth, and logs it, instead of dropping a whole app element and leaving a blank page.
- `eng-shadow-dom-upstream`: Shadow DOM in the engine (✔ done · unrated). Real shadow DOM in the engine (Blitz fork, behind a feature flag), so web components keep their own styles and slots instead of the light-DOM shim; merged, with the Blitz pin at 8e7c0e3f.
- `js-code-census-measured`: Compiled-code memory census (✔ done · unrated). Measured how much memory each way of keeping compiled code in flash would really save on Home Assistant: mapping the code headers and bytecode saves under 2 MB, less than the 3 MB bar, and the biggest design needs that one first.
- `js-code-constants-flash`: Code constants read from flash (↷ superseded). Keep the constants of compiled code (strings, atoms, numbers) in flash instead of memory, the second saving the owner approved.
- `js-code-to-store-design`: Function record design (✔ done · unrated). A measured plan for what an evicted function keeps in memory (a small stub) and what goes to the store (a record), with the saving of each piece.
- `js-decide-generic-code-eviction`: Evict code state generically (✔ done · n/a). The owner asked for one general rule for what code state leaves memory, a stub and a record, instead of a separate fix for each item.
- `js-decide-one-storage-layer`: One storage layer (✔ done · n/a). The owner decided on one layered store that tries the SD card and then flash without its users noticing; memory stays each user's own last resort.
- `js-decide-store-sd-else-flash`: Store on SD, else flash (✔ done · n/a). The owner decided that everything the browser stores goes on the SD card when there is one, and in flash otherwise.
- `js-evict-by-pins`: Pins decide code eviction (✔ done · mixed). A function body now stays in memory only while something is using it (a running or suspended call), so async functions and generators can be evicted too.
- `js-intl-native`: Native Intl in the engine (✔ done · unrated). Date, number, list and time-zone formatting (Intl) now comes from native code, English first, instead of a script polyfill that costs about 18 MB of memory on Home Assistant; merged.
  - Review fixes: Gaza, Hebron and Havana keep their listed TZif transitions (tz.bin v2); native allocation caps and linear-time parsing of page input; lone surrogates read as U+FFFD; the tz NVS key sets Config::time_zone and, on the P4, libc TZ; formatting parity corners checked against Node (2026-12-04)
- `js-lazy-atoms`: Load atoms on demand (↷ superseded). Keep QuickJS's table of names (atoms) out of memory until a function needs them.
- `js-lazy-header-trim`: Slimmer lazy function headers (↷ superseded). Keep less debug data in the header each not-yet-loaded function leaves in memory.
- `js-quickjs-arena`: Smaller QuickJS memory blocks (✔ done · unrated). QuickJS's small blocks lose their 8-byte header each, which saves memory on every page: about 1.3 MB on Home Assistant.
- `js-script-text-budget`: Charge script whitespace as whitespace (✔ done · unrated). The page memory budget charged every script-made empty text node like a whole element; it now charges whitespace as whitespace, which removes an over-count of about 4.5 MB on Home Assistant.
- `js-shadow-dom-memory-cost`: Memory cost of real Shadow DOM (✔ done · unrated). Memory figures so far were measured with the light-DOM stand-in for shadow DOM; measure what the real shadow DOM costs in memory, on the Home Assistant yardstick and the corpus pages.
- `js-template-raw-share`: Template raw strings shared (✔ done · very-successful). In a tagged template the raw strings are now the same string as the cooked ones when they are equal, which saves memory with no change to the store.
- `plat-defect-s3-flash-store-reboot`: S3 reboots using the flash store (✔ fixed). With the compiled-script store on flash, the S3 emulator reboots as soon as the engine thread uses it.
- `plat-one-storage-layer`: One storage layer, SD then flash (✔ done · unrated). Everything the browser keeps (page cache, compiled code, saved page data) goes on the SD card when one is there and in flash otherwise, through one layer, so the rest of the browser does not care which.
- `plat-web-features-in-p4-firmware`: Modern web features on the P4 (✔ done · unrated). The real P4 firmware does not yet include web components, ES modules and shadow DOM, which many sites use; turn them on and see what they cost in flash.
- `ci-self-hosted-runner`: Self-hosted CI runner (✔ done · unrated). The Linux CI jobs can run on a runner on the owner's own Kubernetes cluster by setting one repository variable; by default they stay on GitHub's.
- `plat-decide-raise-cut-baseline`: Raise the page-cut speed baseline (✔ done · n/a). The owner agreed to let the emulated page-cut time on the article, links and text-page tests rise, because charging memory honestly matters more than 2 to 20 ms per page load.
- `ci-ha-fit-combined-run`: Measure everything together (✔ done · unrated). One run with every memory saving switched on at once, to check that the separately measured savings really add up.
- `ci-ha-fit-device-build`: Measure like the device does (✔ done · unrated). The test build that measures memory now compiles the JavaScript engine the way the device does, so its numbers no longer read too high.
- `js-arena-block-placement`: Arena blocks fill fullest page first (✖ dead end). Tried placing each new small block in the fullest page of its size class; it changed nothing on Home Assistant or the JavaScript corpus, because the free slots appear after the last allocation.
  - Fullest-page placement built and measured: no change (2026-12-07)
- `js-decide-names-in-record`: Turn on names in the record (✔ done · n/a). Decide whether evicted functions keep their property names in the store: it saves about 0.55 MB at the memory peak but makes each tap about 25 to 65 ms slower.
- `js-defect-long-name-atom-leak`: Long property names leak memory (✔ fixed). In the JavaScript engine, a property name longer than 512 characters that was cut out of a bigger string keeps that whole bigger string alive forever.
- `js-fix-memory-under-counts`: Fix memory under-counts (✔ done · unrated). The page memory budget now never charges a page less than its bytes: no page of 130 test and corpus pages is charged below its size; a garbage collection runs before a script write is refused.
- `js-function-record`: Function records for evicted code (✔ done · unrated). The generic mechanism is built: an evicted function keeps a small stub in memory and the rest in a record in the store, read back when it is called. Chunk 2 is parked; chunk 3 is built but off by default.
  - Chunk 2, the record owns the pool, parked: -0.05 MB at the peak (2026-12-07)
- `plat-decide-shadow-dom-speed-cost`: Accept the Shadow DOM speed cost (✔ done · n/a). Decide whether to live with pages that do not use Shadow DOM being a few percent slower to style and parse, or to fork the style engine to win back a third to a half of it.
- `plat-shadow-dom-speed`: Shadow DOM speed on plain pages (✔ done · unrated). Turning Shadow DOM on slows pages that do not use it by a few percent; the cost is small and what is left needs a fork of the style engine, so the owner decides whether to accept it.
- `eng-budget-accuracy`: Make the memory estimate more accurate (✔ done · unrated). The page memory estimate charges more than the real use, so boards must reserve about 1.5 MB more than they need.
- `eng-measured-memory-check`: Measured memory check before layout (✔ done · unrated). A second safety net reads the real heap and cuts the page when its real bytes would pass the budget.
  - Measured check review fixes: layout to come, one walk when nothing is cut, typing recount, GC pace (2026-12-09)
- `js-runtime-objects`: Census of JavaScript objects (✔ done · unrated). Pages create many small objects while they run; this counted what they cost, then shrank each object and dropped empty property arrays.
  - Objects 40 bytes on 32-bit: -0.62 / -0.68 MB, floors -0.5 MB (2026-12-07)
  - Memory report counts closure variables and Map/Set records: about 1.9 MB that was in no row (2026-12-07)
  - Objects without properties get no property array: -0.16 / -0.14 MB, floors -0.5 MB (2026-12-08)
  - Property definitions on new objects check for out-of-memory; lazy properties retry after a failed build; JSON.stringify no longer depends on Array.prototype; two old leaks fixed, at the owner's request (2026-12-08)
- `js-runtime-strings`: Run-time strings in page memory (✔ done · unrated). Pages create text strings while they run; this found what they are, then shrank them in three ways.
  - Census and ranked designs, docs only (2026-12-07)
  - JSON.parse strings sized when made: -0.32 / -0.43 MB at the peak (2026-12-07)
  - Host string copies: constructed-sheet rules read back from the engine, listener types as atoms: -0.15 / -0.19 MB, floors one step lower (2026-12-08)
  - Values reuse an equal atom's string: -0.08 / -0.13 MB on top of the rest; also fixes in-place concatenation editing an atom's string (2026-12-08)
  - Atom concatenation fix split out as PR #148, closed, superseded by PR #145 (2026-12-08)
  - JSON strings of non-ASCII and escaped text sized exactly; length limit; memory-report double count (PR #153) (2026-12-08)
- `plat-desktop-browser-choices`: Desktop browser choices (✔ done · n/a). The owner settled the desktop browser's defaults, limits and next steps.
- `plat-keep-scroll-margin-off`: Keep scrolling margin off (✔ done · n/a). The owner chose that the P4 renders no strips above or below the screen ahead of time.
- `plat-p4-page-budget`: Real page budget for the P4 (✔ done · unrated). The P4 board gets a page memory budget sized to its real free memory, so large pages load on the board.
- `eng-defect-cache-ignores-vary`: Cache honours Vary headers (✔ fixed). The cache now keeps the request header values a response varies on, and a mismatch is a miss.
- `eng-defect-field-values-uncounted`: Text field values not counted (✔ fixed). The text inside form fields was not charged to the page budget; it is now charged, and refused when it does not fit.
- `eng-defect-starved-pages-hang`: Starved pages never finish (✔ fixed). An animating page that was cut or refused no longer restyles and lays out on every tick; it is resolved once per frame, so starved runs end in under a minute.
- `eng-responsive-images`: Pick the right image size (✔ done · unrated). Pages offer several sizes of one picture; the browser now picks the one that fits (srcset, sizes, picture) instead of always loading the biggest.
- `eng-webp-images`: Show WebP images (✔ done · unrated). WebP pictures now show: the core decodes them at full size, and a WebP too big for the budget keeps its grey placeholder.
- `js-missing-web-apis`: Missing web APIs, measured (✔ done · very-successful). A census of 21 public sites showed which browser features scripts miss; fixing the top ones took the sites that work from 1 to 8.
- `js-observers`: Resize and intersection observers (✔ done · unrated). Scripts can watch elements for size changes and for scrolling into view; MutationObserver is only an inert stand-in for now.
- `plat-desktop-browser`: Desktop browser for Windows and Linux (✔ done · unrated). The engine is also shipped as a desktop browser with a window frame, toolbar and address bar, for Windows and Linux.
  - Desktop docs: corrected store put and start-up figures (2026-12-09)
- `plat-single-file-store-design`: Single-file store design (✔ done · unrated). Designs a store that keeps all cached files in one pack file, because writing many small files is slow.
  - QEMU reboot check: flash-tier store index survives a reboot (2026-12-09)
- `eng-show-svg-files`: Show SVG image files (✔ done · unrated). An img tag pointing at an .svg file now shows on the desktop and in the simulator; the boards keep it off, with the flash cost measured.
- `ci-ha-yardstick-layout-check`: Yardstick checks Home Assistant's layout (✔ done · unrated). The Home Assistant memory yardstick also checks how the dashboard is laid out, so a layout collapse cannot hide behind a lower memory number.
- `eng-measured-check-v2`: Measured check on engine bytes (✔ done · unrated). The measured check counts the engine's own allocations instead of reading the whole heap, so other tasks' bytes cannot confuse it.
- `js-defect-stub-computed-style`: Stub style lookup collapses Home Assistant (✔ fixed). Since the observers landed, Home Assistant's dashboard collapses to one column because getComputedStyle is a stub, and that raised its memory floor.
- `js-real-get-computed-style`: Real getComputedStyle (✔ done · unrated). getComputedStyle returns the styles the engine really computed, instead of a stub, so layout code in pages sees true values.
- `eng-fallible-strip-alloc`: Skip a strip when memory fails (✔ done · unrated). When memory for a drawing strip can't be had, the browser skips that strip instead of crashing.
- `eng-image-png-gif-scaled`: Shrink large PNG and GIF images (✔ done · unrated). Large PNG and GIF images still show grey; shrink them after decoding.
- `eng-webp-shrink-decode`: Shrink WebP while decoding (✔ done · unrated). Big WebP pictures are shrunk as they are decoded, so memory holds only the small result.
- `js-cssom-sheet`: CSSOM style sheet access (✔ done · unrated). Scripts can read a style element's sheet and document.styleSheets; BBC News stops on them.
- `js-inert-create-html-document`: Inert documents from createHTMLDocument (✔ done · unrated). A document made by script becomes a real second document, not a detached part of the page's tree.
- `js-readable-stream`: ReadableStream for scripts (✔ done · unrated). Next.js App Router pages need ReadableStream for their flight data; it is missing.
- `js-real-mutation-observer`: Real MutationObserver (✔ done · unrated). Scripts get real change records for DOM writes, as UI libraries expect; today the observer never reports.
- `eng-defect-paint-scratch`: Painting needs unestimated scratch (✔ fixed). Drawing a page briefly needs much more memory than the estimate counts.
- `eng-image-fair-share`: Fair memory share between images (✔ done · unrated). Share image memory fairly so one huge photo doesn't leave the next ones grey.
- `eng-image-peak-only-while-decoding`: Charge decode peaks only while decoding (✔ done · unrated). A picture needs extra memory only while it decodes; keep only what it holds afterwards on the page's account.
- `eng-raster-scratch-counted-twice`: Raster scratch reserved twice (✔ fixed). Drawing scratch memory may be reserved both outside and inside the page budget.
- `js-defect-s3-gcc-mismatch`: Mixed GCC releases on the ESP32-S3 (✔ fixed). On the ESP32-S3, QuickJS's C code is compiled with a newer GCC (15.2, from rustup's esp toolchain) than the one ESP-IDF is built and linked with (14.2).
- `js-j2-on-device`: Scripts in the board firmware (✔ done · unrated). Build the script support into the P4 and S3 firmware, with live connections on the device, and run the corpus in both emulators.
- `js-react-hydration`: React hydration on real sites (✔ done · unrated). React-built sites keep their server-rendered page instead of throwing it away and drawing it again.
- `js-date-local-time`: Date uses the board time zone (✔ done · unrated). Make a script's Date use the board's configured time zone for local time, so it agrees with Intl; the board wiring is in, the host and a device check are not.
- `js-defect-noscript-shown`: Noscript text shows when scripts run (✔ fixed). A page's <noscript> fallback text is meant to disappear once its scripts run, but it still shows, because the parser always treats scripts as off.
- `js-small-gaps-after-hydration`: Time zone, languages, Attr checks (✔ fixed). Small script gaps found while fixing React: the time zone, the language list and a spoofable attribute check.
- `doc-cleanup-pr96-116`: Cleanup pass over #96 to #116 (✔ done · unrated). A review-and-fix pass over the last batch of Home Assistant memory work, before the next release.
- `js-defect-style-attribute-stale`: Style attribute stale after style writes (✔ fixed). After a script sets el.style.color, the element's style attribute still shows the old text.

</details>

<details><summary><b>Nov 2026</b>: 57 done, 5 abandoned</summary>

- `ci-emulation-check`: Check ESP32 emulation options (✔ done · mixed). See whether the P4 boots in QEMU or Wokwi; otherwise emulate only the S3.
- `ci-workspace-skeleton`: Workspace skeleton (✔ done · unrated). Empty Cargo workspace, ADRs 0001-0006, this roadmap and a first CI workflow.
- `doc-corpus-choice`: Choose the test page corpus (✔ done · n/a). Test pages are Home Assistant-like, server-rendered sites and a simple custom dashboard.
- `doc-name-embedded-browser`: Name the project (✔ done · n/a). The owner chose the name embedded-browser.
- `doc-public-repo`: Make the repository public (✔ done · n/a). The repository is public under MIT OR Apache-2.0, so test pages must be safe to publish.
- `eng-blitz-builds-esp`: Blitz builds for ESP32 targets (✔ done · mixed). Find out whether Blitz compiles for the P4 and S3, how big the P4 image is, and whether Stylo spawns threads.
- `eng-m0-go-no-go`: Go or no-go on Blitz (✔ done · n/a). The owner chose go with Blitz: it builds for the P4 with two shallow shims, the image is 6.3 MiB and peak heap is at most 10.5 MB.
- `eng-m1-host-mvp`: First browser on the host (↷ superseded). The core engine and simulator render the test pages on a PC, and taps follow links. Split into rendering, input, scrolling and keyboard slices.
- `eng-m1-render`: First render through the core (✔ done · unrated). The core library and the PC simulator load and draw the test pages, redrawing only what changed, within the memory budget.
- `eng-peak-heap`: Measure peak heap by category (✔ done · successful). Measure how much memory the engine needs for each corpus page, split by what uses it.
- `eng-raster-estimate`: Estimate raster speed (✔ done · mixed). Time the two software rasterizers on the host to guess how fast the P4 will draw.
- `eng-std-only-esp-idf`: Target ESP-IDF std only (✔ done · n/a). All Servo parts need std, so the engine runs on ESP-IDF std boards only; no_std chips are out.
- `js-host-spike`: Run corpus scripts in QuickJS (✔ done · mixed). On the host, run the small corpus scripts in QuickJS-ng to learn how much memory and which web APIs they need.
- `js-no-js-in-v1`: No JavaScript in v1 (✔ done · n/a). Version 1 renders pages without running scripts; JavaScript is a parallel track.
- `plat-boards-p4-first`: ESP32-P4 first, then S3 (✔ done · n/a). The ESP32-P4 boards come first, then the two ESP32-S3 boards.
- `ci-licence-check`: Licence check in CI (✔ done · unrated). cargo-deny checks every dependency's licence, source and advisories on each push; one data licence for the simulator's certificate list is allowed by name.
  - Wikipedia-scale heap test page (2026-11-28)
  - Lockfile off yanked serde 1.0.229 so cargo-deny passes (2026-12-09)
- `eng-m1-blitz-fork-gaps`: Fix Blitz rendering gaps in fork (✔ done · unrated). The table caption, the search box's grey placeholder and the search box's width now render like Chromium, through our own copy of Blitz. The gradient difference turned out to be the screen's 16-bit colour, not a Blitz bug.
- `eng-m1-heap-text-pages`: Heap on text-heavy pages (✔ done · unrated). Found where the memory goes on pages with a lot of text, cut some of it in our own code, and worked out which real pages fit on each board.
- `eng-m1-scroll-strip-cache`: Scrolling from a strip cache (✔ done · unrated). Dragging scrolls the page smoothly by copying from pre-drawn strips, drawing new strips a little at a time.
- `eng-m1-touch-events-forms`: Touch, events and forms (✔ done · unrated). Tapping the screen follows links, presses buttons and focuses form fields; the simulator turns mouse clicks into taps.
- `plat-defect-s3-paint-crash`: ESP32-S3 crash in first paint (✔ fixed). The S3 crashed in the first paint because of a compiler bug triggered by 32- and 64-byte aligned SIMD types; our fearless_simd fork caps them at 16 and the S3 QEMU run now finishes with the host's checksum.
- `ci-gate-engine-and-device-heap`: Gate engine heap and device total (✔ done · unrated). The memory check now reports two numbers per page: the engine alone, and the whole device including the scroll cache after scrolling and opening a second page, each with its own limit.
- `eng-content-encoding`: gzip and deflate in the core (✔ done · unrated). Pages are fetched compressed, which saves network time and bandwidth, and a tiny compressed file that expands to gigabytes cannot exhaust memory.
- `eng-cookie-jar`: Cookie jar in the core (✔ done · unrated). Sites that remember a login or a setting through cookies now work, and the cookies that should last are kept across restarts.
- `eng-decide-dithering`: Dither images on the panel (✔ done · n/a). The owner turned dithering on for the 16-bit colour conversion, since an earlier experiment showed it removes the gradient bands.
- `eng-decide-dom-nodes-limit`: Default limit on page elements (✔ done · n/a). The owner chose to keep the limit at 20 000 elements.
- `eng-decide-strip-cache-in-gate`: Strip cache in the memory gate (✔ done · n/a). The owner decided the scroll cache counts as device memory: the gate holds the engine heap to 12 MB and engine plus scroll cache to 18 MB, each measured on its own.
- `eng-defect-ledger-light-blocks`: Heap bound light for tiny blocks (✔ fixed). The memory estimate that decides where a too-large page is cut was too low for some page shapes; it is now fitted to many more pages and stays above all of them, at the price of showing less of large articles.
- `eng-defect-navigation-overlap`: Old page kept during navigation (✔ fixed). Opening a second page parsed it while the first was still in memory, so two pages' worth of memory was needed at once; the old page is now released first.
- `eng-defect-nodes-over-heap-abort`: Pages over the heap abort (✔ fixed). With the node limit kept at 20 000, a text-heavy page of 12 000 to 20 000 elements is accepted but needs more memory than the P4's engine budget, and the program stops with an out-of-memory error instead of showing a placeholder.
- `eng-defect-parse-before-node-limit`: Node limit checked after parse (✔ fixed). A large page that will be refused for having too many elements first uses more memory than the P4 has while it is being read.
- `eng-dither-rgb565`: Ordered dither in RGB565 (✔ done · unrated). Colours are now rounded to 16 bits with a fixed dot pattern tied to the position on the page, so a gradient looks smooth and the same page point is the same pixel however it was drawn or scrolled.
- `eng-fork-text-heap`: Fork: cut text layout heap (✔ done · unrated). Change our Blitz (and if needed Parley) fork so text takes about half the memory, which lets medium-size articles fit on the P4.
- `eng-load-status`: Load status of the last navigation (✔ done · unrated). Firmware can ask whether the page loaded instead of fetching it a second time to find out.
- `eng-m1-blobstore-http-cache`: Storage and HTTP cache (✔ done · unrated). Pages and their files are kept on storage, so a repeated visit or the back button needs no network.
- `eng-m1-onscreen-keyboard`: On-screen keyboard (✔ done · unrated). A small keyboard drawn on the screen lets you type into text fields.
- `eng-nav-heap-overhead`: Navigation costs about 1 MB extra (✔ done · unrated). Opening a page right after a heavy one used about 1 MB more memory than opening it fresh, because the old page was still in memory while the new one downloaded; the old page is now freed first.
- `eng-truncate-page`: Cut a too-large page short (✔ done · unrated). A page that is too big for the device's memory is now shown from its start and ends with a note saying it was cut short, instead of being refused or crashing.
- `js-engine-bakeoff`: Rust JS engines against QuickJS (✔ done · mixed). The owner would rather run a JavaScript engine written in Rust, so current Rust engines were compared with QuickJS-ng before J1 starts.
- `js-rust-engine-boa`: Boa as the device JS engine (✖ dead end). Check whether Boa, the most complete JavaScript engine written in Rust, could replace QuickJS-ng on the device.
- `js-rust-engine-brimstone`: Brimstone as the device JS engine (✖ dead end). Check whether Brimstone, a JavaScript engine written in Rust, could replace QuickJS-ng on the device.
- `js-rust-engine-nova`: Nova as the device JS engine (✖ dead end). Check whether Nova, a JavaScript engine written in Rust, could replace QuickJS-ng on the device.
- `js-rust-engine-viperjs`: ViperJS as the device JS engine (✖ dead end). Check whether ViperJS, a young dependency-free JavaScript engine written in Rust with heap and time budgets, could replace QuickJS-ng on the device.
- `plat-esp-adapters-s3-qemu`: Engine on the ESP32-S3 in QEMU (✔ done · successful). The real browser engine now runs on an emulated ESP32-S3 and draws a test page on the emulated screen, loaded from flash or fetched over the emulated network; CI checks the screenshot.
- `ci-house-pins-and-cache`: CI pin checks and pinned actions (✔ done · unrated). CI fails when the Blitz, Parley and fearless_simd fork pins differ between the root and board manifests or when two stylo versions are built; third-party actions are pinned by commit; the over-limit GitHub cache was pruned to the newest entries.
  - pin-project-lite 0.2.19 after 0.2.18 was yanked, all six lockfiles (2026-12-03)
- `ci-keyboard-heap-gate`: Keyboard in the heap gate (✔ done · unrated). The memory test now shows the on-screen keyboard and checks that the device still fits.
- `eng-cache-stale-on-error`: Stale copy on network error (✔ done · unrated). With the network down, a page you visited before still opens instead of an error.
- `eng-cut-after-style`: Cut the page after styling it (✔ done · successful). Large pages are now cut after the browser knows what is hidden and what makes a box, so the estimate is closer to the real memory and long articles show more, with the same safety margin.
- `eng-cut-gaps`: Styled cut: the gaps (✔ done · unrated). Long pages are cut the same way whether their images arrive early or late, taps on long pages no longer recount the whole page, and a few edge cases of the cut are fixed.
- `eng-decide-page-heap-10`: Give pages 1 MB more heap? (✔ done · n/a). The owner decides whether to give pages 1 MB more of the 12 MB, with or without an emergency reserve in the board's allocator, in exchange for a smaller safety margin.
- `eng-defect-cut-after-body`: Trailing comment empties the body (✔ fixed). If a page just over the memory budget ended with a comment after its body, the browser showed an empty page instead of dropping the comment.
- `eng-defect-cut-before-subresources`: Cut while images are in flight (✔ fixed). On a real network images arrive after the page; the cut, made at once and never undone, kept memory free for them and showed a quarter less text than the tests, where everything arrives at once.
- `eng-defect-cut-mid-word`: Text cut mid-word (✔ fixed). When a long block of text had to be cut in the middle, it could end in the middle of a word instead of at a space.
- `eng-defect-cut-note-recut`: The cut note re-cut itself (✔ fixed). The 'page cut short' note was added after the memory check, so on some pages it pushed the page just over, and every later tap removed and re-added it and redrew the whole screen.
- `eng-defect-implicit-submit-multifield`: Enter skips multi-field forms (✔ fixed). Pressing Enter in a field of a form with several fields now presses its Send button, as browsers do.
- `eng-redirects-in-core`: The core follows redirects (✔ done · unrated). Logging in through a redirect now works: the cookie the site sets on the way is kept and sent on to the page it redirects to.
- `js-engine-quickjs-ng`: QuickJS-ng as the JS engine (✔ done · n/a). The owner chose QuickJS-ng, written in C, as the on-device JavaScript engine, because no Rust engine passed the bake-off; everything around it is Rust, behind a small engine interface so a Rust engine such as ViperJS can replace it later.
- `js-on-device-s3`: JavaScript on the S3 boards too (✔ done · n/a). The owner decided that the S3 boards also run JavaScript on the device, although their flash is nearly full; room comes from trimming elsewhere, and raising the 8 MiB image budget needs the owner's approval.
- `js-quickjs-emulated`: QuickJS runs in the emulators (✔ done · successful). Build the QuickJS-ng engine into the P4 and S3 firmware and measure it in the emulators before the hardware arrives: flash cost, memory, script load times and runaway scripts.
- `plat-espnet-all-headers`: EspNet keeps every Set-Cookie (✔ done · unrated). A site that sets several cookies in one response now sets all of them on the device, not just one.
- `plat-p4-speed-emulated`: ESP32-P4 speed estimated in QEMU (✔ done · unrated). Run the test pages in the P4 emulator and count instructions for each step (parse, style, cut, layout, the first frame, a tap highlight, a drag), to see before the hardware arrives which of H1's speed targets are at risk.
- `plat-s3-load-status`: S3 firmware uses load status (✔ done · unrated). The test firmware no longer downloads the page twice to find out whether it loaded.

</details>
<!-- END GENERATED: done-by-month -->

## Tracks

<!-- BEGIN GENERATED: tracks -->
Each track has its own page with its tree, node table and per-node details.

- [eng - engine](roadmap/tracks/eng.md): 91 nodes (74 done, 1 in progress, 7 next, 8 parked, 1 abandoned)
- [plat - platform](roadmap/tracks/plat.md): 45 nodes (28 done, 4 next, 11 blocked, 2 parked)
- [js - JavaScript](roadmap/tracks/js.md): 98 nodes (69 done, 1 in progress, 7 next, 8 blocked, 2 parked, 11 abandoned)
- [ci - build and test](roadmap/tracks/ci.md): 14 nodes (12 done, 1 next, 1 parked)
- [doc - documentation](roadmap/tracks/doc.md): 6 nodes (6 done)
<!-- END GENERATED: tracks -->
