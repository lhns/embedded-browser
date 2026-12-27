# QuickJS-ng in the emulators (J1, emulated part)

Roadmap node `js-quickjs-emulated`. Question: does QuickJS-ng (`rquickjs` 0.14.0, QuickJS-ng 0.16.2) build into the P4 and S3 firmware, fit their flash, and meet J1's targets in QEMU, before H1 hardware? Date: 2026-11-30. Code: `crates/embedded-browser-js` (engine trait, measurement suite), `scripts/esp-cc-env.sh` (cross build), board features `js` and `js-bench`.

## Short answer

In the emulators QuickJS-ng builds for both chips, fits their flash, stays far under J1's idle RAM limit and ends every runaway script as a JS error. Speed is not settled here: the P4's instruction count puts both load times inside their targets, but that is an estimate, and J1's timing gate stays with H1.

| J1 target | P4 (QEMU, instruction count) | S3 (QEMU, wall clock) | verdict |
|---|---|---|---|
| flash added ≤ 1.5 MB | **+0.51 MiB** (engine); image 6.83 MiB of 8 | **+0.45 MiB** (engine); image 7.65 MiB of 8 | pass both |
| idle RAM ≤ 1 MB (runtime + full context) | **152 KB** | **152 KB** | pass |
| 100 KB script cold ≤ 3 s | **87.5 M instructions: 0.22–0.44 s** at 400 MHz, IPC 1.0–0.5 | 10.4 s wall clock in QEMU (says nothing about the chip); est. **0.3–1.0 s** on the chip | estimate only; open for H1 |
| cached bytecode ≤ 300 ms | **6.1 M instructions: 15–31 ms** | 328 ms wall clock in QEMU; est. **20–70 ms** on the chip | estimate only; open for H1 |
| runaway scripts never abort | memory, endless loop (also inside `try`), recursion: all end as JS errors | same | pass |

- **Both chips fit with JS.** The S3 has 0.35 MiB (361 936 bytes) left under the 8 MiB budget with the engine, and 0.12 MiB (124 528 bytes) with the measurement suite and its corpus as well. No budget change; no trim beyond the compiler flags below was needed.
- **Cold parse is much faster than M0's derate predicted.** M0 estimated 0.7–2.5 s for 100 KB on the P4 from host timings × 20–75. The instruction count gives 0.22–0.44 s, so the original "100 KB in ≤ 300 ms" target is within reach even without the bytecode cache, at IPC near 1. These are still estimates: the IPC range is an assumption and H1 measures the real time.
- **The corpus runs on both chips** with the M0 stub DOM, every item to completion with no exceptions. Peak heaps (stub excluded) match the M0 i686 figures: htmx 936 KB, the others 309–369 KB.
- **The S3 image needs two compiler flags** for QuickJS's C, both in `scripts/esp-cc-env.sh`: `-fno-pic` (without it 15 KB of QuickJS's constant tables land in internal DRAM) and `-D__STDC_NO_ATOMICS__=1` (drops the JS `Atomics` object, the only S32C1I user in QuickJS). The realign scan stays clean, and the S3 ELF has no more real CAS sites with JS than without.

## Method

- **Builds:** the board features build the same firmware with the engine.
  - `js` links the engine and runs one `eval` (the engine's real flash cost).
  - `js-bench` adds the measurement suite (`embedded_browser_js::bench`) with its corpus: the stub DOM (60 KB of JS), htmx (52 KB) and the corpus pages.
  - The P4 numbers are the hardware image with `measured-set` (as in the size gate); the run is the emulator variant (`qemu js-bench`, PSRAM shim).
  - The S3 numbers are `boards/s3-qemu-browser`, the engine on the S3, which also renders the dashboard golden after the JS run.
- **Cross build** (`scripts/esp-cc-env.sh`, sourced by both build scripts):
  - `rquickjs-sys` ships no bindings for the ESP targets, so the `bindgen` feature is on. bindgen gets the GCC toolchain's newlib sysroot and a clang triple it knows (`riscv32-unknown-elf`, `xtensa-esp-elf` with the esp clang).
  - cc-rs gets the ESP GCC (it would pick the host `cc` for these custom-spec targets), `-mabi=ilp32f` on the P4 (cc-rs derives soft-float `ilp32`), `-mlongcalls` on the S3, and `-fno-pic` on both.
  - The C is built at cc-rs's `-Os` (the release profile's `opt-level = "s"`) with `-ffunction-sections -fdata-sections`; the ESP-IDF link garbage-collects sections.
  - On the S3 the C compiler was at first the esp Rust toolchain's GCC (esp-15.2.0, first on `PATH` after `export-esp.sh`), while ESP-IDF and the link use embuild's esp-14.2.0. Since 2026-12-27 cc-rs gets ESP-IDF's GCC (`scripts/xtensa-idf-gcc.sh`), and the S3 builds fail if the ELF's `.comment` names the esp Rust toolchain's GCC (`scripts/check-gcc-release.sh`) or lacks ESP-IDF's. The toolchain is the one ESP-IDF's tools.json pins; the cache of its path is checked against that pin on every use, so an ESP-IDF bump re-resolves it. bindgen reads the same toolchain's headers, except on a cold cache: there ESP-IDF's toolchain is not installed yet when the build starts, so that one build's bindgen reads the esp Rust toolchain's headers (the build log says so).
  - No fork was needed.
- **The suite** (`crates/embedded-browser-js/src/bench.rs`), on its own thread with a 512 KB stack in PSRAM, JS stack limit 256 KB:
  1. Idle: a runtime with a full context, through the engine trait. The heap counts every allocation QuickJS makes, through rquickjs's allocator hook (as M0). The system figure is the ESP-IDF heap delta.
  2. Corpus: M0's stub-DOM harness (now `embedded_browser_js::harness`, shared with `tools/js-spike`) runs the custom dashboard, Tasmota, ESPHome v1 and htmx, each with its event loop and synthetic clicks. Peak heap excludes the stub DOM's own share, as in M0.
  3. Cold: htmx twice, each copy wrapped in `(function(){ ... });` (104 400 bytes, the bake-off's input): compile only, then run (which only creates the closures), then stripped bytecode (no source kept) loaded in a fresh engine.
  4. Runaway: unbounded allocation under a 2 MB cap, `for(;;){}`, the same inside `try`/`catch` (200 ms interrupt), and unbounded recursion. Each must end as a JS error, after which a fresh engine must evaluate `1+1`.
- **P4 timing:** QEMU with `-icount shift=0`, so a firmware millisecond is a million guest instructions. Converted as in M0 (docs/m0/emulation-results.md): 400 MHz with IPC 1.0 (best case) to 0.5 (PSRAM and cache misses). The P4 has no double-precision FPU, so double arithmetic runs as soft-float routines, which the count includes.
- **S3 timing:** QEMU wall clock only (the S3's `-icount` mode hangs after the bootloader), on a busy host. It says nothing about the chip. The chip estimate takes the P4's instruction count, allows 0.8–1.3x for the Xtensa ISA, and assumes 240 MHz at IPC 1.0–0.5.
- **Corpus scripts:** Tasmota and ESPHome v1 are not committed (their licences). The local runs embedded them (`python tools/js-spike/fetch_corpus.py --no-ha`); CI builds without them and the suite prints `skipped (not fetched)` for both. That makes the local `js-bench` images about 7 KB larger than CI's. The `js` images do not embed any corpus.

## Flash

App image (`espflash save-image`) sizes in bytes; budget 8 MiB = 8 388 608.

| image | P4 (`measured-set`) | S3 (`s3-qemu-browser`) |
|---|---|---|
| without JS | 6 621 424 (6.31 MiB) | 7 553 168 (7.20 MiB) |
| `js` (engine, one eval) | 7 157 520 (6.83 MiB), **+536 096** | 8 026 672 (7.65 MiB), **+473 504** |
| `js-bench` (suite + corpus) | 7 394 496 (7.05 MiB), +773 072 | 8 264 080 (7.88 MiB), +710 912 |
| left under 8 MiB | 1 231 088 (`js`), 994 112 (`js-bench`) | **361 936** (`js`), 124 528 (`js-bench`) |

- **Against M0's estimate:** M0 estimated 0.55–0.75 MB of P4 flash from rv32 objects; the real delta is 0.51 MiB, below it. The S3 delta is 0.45 MiB, below the bake-off's 7.7–7.9 MiB image estimate (7.65 MiB).
- **What the P4 delta is** (symbol sizes, `js` against without): 494 KB of symbols.
  - About 360 KB are QuickJS's own functions; `JS_CallInternal` alone is 28 KB, the parser and compiler about 60 KB.
  - The rquickjs glue is under 7 KB of Rust.
  - The rest is static C helpers, Unicode tables (`unicode_decomp_data` 9 KB, `unicode_gc_table` 4 KB) and newlib functions QuickJS pulls in: `vfprintf`/`svfprintf`/`ssvfiscanf`/`strtod`, about 30 KB.
- **The suite adds 237 KB** on the P4: the stub DOM, htmx and the pages as text (about 135 KB), the harness and its HTML parser, plus the fetched scripts locally.
- **Trims applied, and what each saves:**
  - `-D__STDC_NO_ATOMICS__=1` (S3 only): drops the `Atomics` object, about 4 KB on the P4 figure (`js_atomics_*`). Its real purpose is PSRAM safety (ADR 0007); the P4 keeps `Atomics`.
  - `-fno-pic`: needed to link at all on the P4 (the ESP-IDF linker script discards `.got.plt`). On the S3 it moves QuickJS's constant tables from `.dram0.data` to flash: 23 040 bytes less flash and 14.8 KB of internal DRAM back (the internal heap is 479 KB with and without JS, against 465 KB with `-fPIC`).
  - Splitting the board feature into `js` and `js-bench`: the measurement payload (237 KB) stays out of the engine's figure and out of any production image.
- **Trims not needed now, in order of size if the S3 runs short:**
  - QuickJS has no build switch for BigInt, regexp or the Unicode tables in 0.16.2, so cutting them means a fork that stubs whole intrinsics (`Context::custom` with fewer intrinsics drops their C only if nothing else references them).
  - `JS_ComputeMemoryUsage`/`JS_DumpMemoryUsage` (6.4 KB on the P4) and the `fprintf` family they pull in (about 20 KB) go if rquickjs's `memory_usage` is never linked.
  - The usual engine-side trims: font bytes and Stylo property tables (docs/m0/esp-build-results.md attribution).
- **Partitions:** both boards have one factory partition (14 MiB then, 12 MiB since 2026-12-04, the budget) and no OTA slot (`partitions.csv`), so 8 MiB was a budget, not a partition limit. OTA would halve the space per slot and is not planned for M0.

## RAM

| | P4 | S3 | M0 (i686 host) |
|---|---|---|---|
| idle, runtime + full context (allocator) | 155 624 B | 155 624 B | 152 KB |
| idle, system heap delta | 156 280 B | 156 336 B | — |
| custom dashboard peak / end | 316 792 / 306 568 B | same | 309 KB / 299 KB |
| Tasmota peak / end | 378 224 / 301 984 B | same | 368 KB / 283 KB |
| ESPHome v1 peak / end | 326 336 / 303 040 B | same | 319 KB / 296 KB |
| htmx peak / end | **958 648** / 811 256 B | same | 936 KB / 792 KB |
| htmx peak from stripped bytecode | 817 432 B | (not run on the S3) | 798 KB |
| 104 KB cold script, heap after run | 161 224 B | same | — |

- **Same figures on both chips:** both are 32-bit with the same allocator accounting, so the heaps match to the byte. The S3 run skips the stripped-bytecode corpus pass for that reason (it costs minutes of emulator time).
- **htmx is the one item near 1 MB**, as in M0. Loaded as stripped bytecode it drops by 141 KB, which J2's bytecode cache gets for free.
- **Internal RAM:** with `-fno-pic` QuickJS adds 168 bytes of static internal DRAM (`.dram0.data` and `.bss`; the internal heap stays 479 KB) to the S3's static internal DRAM. Its heap goes to PSRAM (the S3 sets the malloc threshold to 0). The suite's PSRAM peak was 2.6 MB, during the 2 MB runaway case.

## Load time

P4: instruction count from `-icount shift=0`, then 400 MHz at IPC 1.0–0.5. S3: QEMU wall clock on a busy host, then the chip estimate from the Method section.

| | P4 instructions | P4 time | S3 QEMU wall clock | S3 estimate | host x86_64 (release) |
|---|---|---|---|---|---|
| 104 400 B cold compile | 87.5 M | **0.22–0.44 s** | 10.4 s | 0.3–1.0 s | 24.5 ms |
| run (closures only) | 1.6 M | 4–8 ms | 147 ms | — | 1.4 ms |
| stripped bytecode load (134 087 B) | 6.1 M | **15–31 ms** | 328 ms | 20–70 ms | 1.3 ms |
| htmx compile (52 KB) | 35.1 M | 88–176 ms | 4.5 s | — | 12.3 ms |
| htmx run / events (10 s virtual + clicks) | 2.5 M / 580 M | 6 ms / 1.5–2.9 s | 0.2 s / 88 s | — | 1.3 / 192 ms |
| custom dashboard compile | 1.6 M | 4–8 ms | 281 ms | — | 0.7 ms |
| Tasmota, ESPHome v1 compile | 1.2 M, 1.5 M | 3–4 ms | 211, 158 ms | — | 0.4–0.5 ms |

- **S3 wall clock varies with the host, by 20x:** on the GitHub runner of PR 28 the same image compiled the 104 KB input in 474 ms and loaded its bytecode in 31 ms (10.4 s and 328 ms on the shared local host above). Neither is the chip's time.
- **The P4 counts are deterministic:** the CI run printed the same instruction counts as the local one.
- **Compile against execution:** for every item compile is separate from the first run, and both are separate from the event phase (timers, network replies and clicks over 10 s of virtual time, plus 3 s per click). htmx's event phase is 580 M instructions because the stub DOM is written in JS; native bindings (J2) do that work in Rust.
- **Instructions per source byte:** about 840 per byte for the 104 KB input and 670 for htmx alone.
- **M0's derate was pessimistic.** M0 put the P4 at 20–75x slower than the i686 host. Against the x86_64 release host here, the P4 estimate is 9–18x slower for the cold compile. M0's derate also had a PSRAM penalty on top; the IPC 0.5 bound is meant to cover that, and H1 decides.
- **The bytecode cache is 14x faster than compiling** on the P4 count (6.1 M against 87.5 M). Stripped bytecode is 1.28x the source size.

## Runaway scripts

Each case in a fresh engine (2 MB heap cap, 256 KB JS stack, 200 ms interrupt), on both chips:

| case | result |
|---|---|
| unbounded allocation (`a.push({...})` forever) | `out of memory`: QuickJS cannot even allocate the error object at the cap, so the exception value is null; the engine returns an error, nothing aborts |
| `for(;;){}` | `InternalError: interrupted` |
| `try { for(;;){} } catch (e) {}` | `InternalError: interrupted` (the interrupt is not catchable) |
| unbounded recursion | `RangeError: Maximum call stack size exceeded` |

After every case a fresh engine evaluates `1+1` to `2`, and the firmware goes on to render the page (S3) or finish (P4).

- **On the S3 the memory case first hit the 200 ms interrupt:** QEMU's Xtensa is slow enough that filling 2 MB took longer. The suite now gives the memory case the corpus wall limit, so it ends at the heap cap as on the P4.

## Realign scan and atomics (S3)

- **The realign scan** (`scripts/scan-xtensa-realign.py`) reports 0 functions for the `js` and `js-bench` ELFs.
  - The scan's pattern is the LLVM bug's (realign with `and a1` after `entry`). QuickJS's C is compiled by GCC, which has no such bug, so a clean scan here covers the Rust code and does not validate GCC's.
  - It stays a gate because it covers the whole ELF.
- **Atomics:** the S3 target spec's `-s32c1i` governs LLVM, not GCC. QuickJS-ng enables `CONFIG_ATOMICS` by default, whose `atomic_*` calls GCC would emit as inline S32C1I. `-D__STDC_NO_ATOMICS__=1` turns that off.
  - Checked on the final `js` and `js-bench` ELFs: no `js_atomics` symbol, and real CAS sites (S32C1I within 8 instructions after a write to SCOMPARE1, the awk in docs/m0/esp-build-results.md) are 11 functions with and without JS.
  - Other `s32c1i` matches inside QuickJS functions are literal-pool data that objdump decodes as instructions.

## CI

- **`cross-p4`:** builds the hardware image with `measured-set js-bench` (size gate `[p4-function-ev-js]`) and the emulator variant `qemu js-bench` in its own target dir (since the speed estimate `qemu js-bench speed` without default features, docs/m1/p4-speed-estimate.md). That variant runs in QEMU from the P4 build image, which now carries Espressif's RISC-V QEMU, with `-icount shift=0`. It must print `js: done` and `eb-hello: done`; the run takes about 3 minutes.
- **`qemu-s3`:** builds `s3-qemu-browser` with `js-bench` and runs it in flash mode. It must print `js: done`, then match the dashboard golden. Size gate `[s3-qemu-browser-js]`. The firmware reaches READY after about 4.5 minutes here, most of it the JS suite.
- **Host:** the crate's `bench` feature is clippy-checked and tested on its own (no workspace member enables it).
- The gates check the `js-bench` images, the larger of the two, so the engine-only image is covered too.

## Corpus on the device (QEMU)

The J2 corpus runs through the real script host (`QuickJsHost`) in both emulators, with live connections.

- **Server:** `scripts/qemu-corpus-server.py` (Python stdlib) runs in the container, one port per item (8101 dashboard, 8102 htmx, 8103 petite-vue, 8104 esphome-v1, 8105 tasmota). It serves the item's page and files, and answers the rest from `fixtures.json` with the rules of `replay.rs`: HTTP rows, WebSocket (RFC 6455) and Server-Sent Events. The firmware reaches it at 10.0.2.2 through `EspNet`.
- **Driver:** `boards/shared-qemu/corpus.rs`, shared by both boards. Per item it loads the page, waits for values (read with `queue_eval` and console lines), taps with real touch events, and counts `Error` log lines. An item passes with every check true and no script errors. Tasmota and esphome need their scripts fetched (`tools/js-spike/fetch_corpus.py`); without them they are skipped.
- **Numbers:** "busy" is the time inside `tick`, `touch` and the render call only. On the P4, `-icount shift=0` makes 1 us of guest time 1000 instructions, so busy is the instruction count. Tap-to-pixel runs from the touch down to the first render with damage.
- **Gate:** CI fails unless 0 items failed and dashboard, htmx and petite-vue passed, plus Tasmota and ESPHome whenever their scripts were fetched. A page that does not load fails; only a 404 for a fetched script skips. The S3 run must also reach READY afterwards without a crash (`qemu-s3` mode `corpus`, `real-p4`). The S3 QEMU runs on wall-clock time only, so its figures are slow and not comparable.

CI results (PR #204; P4 figures are busy microseconds under `-icount shift=0`, so thousand-instruction units):

| Item | S3 | P4 | P4 load busy (us) | P4 tap-to-pixel busy (us) |
|---|---|---|---|---|
| dashboard | ok | ok | 187,092 | 154,888 |
| htmx | ok | ok | 209,678 | 59,371 |
| petite-vue | ok | ok | 159,404 | 30,865 |
| esphome-v1 | ok | ok | 187,236 | 32,652 |
| tasmota | ok | ok | 164,050 | 23,029 |

The S3's wall-clock figures (1.5 to 1.9 s load, 0.1 to 1.1 s tap-to-pixel) only show that it runs.

- **On the chip, as estimated earlier** (400 MHz, IPC 1.0 to 0.5): loads of 104 to 210 M instructions (the dashboard varied from 104 to 187 M between two runs) are 0.26 to 1.05 s. Taps of 23 to 59 M instructions are 58 to 295 ms, so htmx's tap (59 M, 148 to 295 ms) can exceed 100 ms too. The dashboard's theme tap, 155 M instructions, is 0.39 to 0.77 s: it changes the whole page, so the full 1024x600 frame is drawn again, and `render_raw` redraws the whole frame in any case. That is above J2's 100 ms p95 touch-to-pixel target. `js-j2-hardware-targets` measures it on the board, where `present` draws only the damage.
- **Counts include other threads:** EspNet's workers and lwIP run in the same guest. Their work done during a `tick` is counted too, so the figures are not gated against a baseline.

## Open

- **H1:** the P4 times are instruction counts converted at an assumed IPC; J1's timing gate stays with the hardware. The S3 has no measured time at all, only the estimate.
- **J2 inputs:**
  - Take the JS memory limit out of the page heap budget (`page_heap`), so JS and layout do not share one cap.
  - Run a GC at navigation.
  - Load page scripts as stripped bytecode (141 KB less for htmx).
- **S3 flash:** 0.35 MiB are left with the engine, 0.12 MiB with the measurement suite. Any new S3 feature now competes with JS for that room (ADR 0004).
- **The memory runaway ends with a null exception** (no error object at the cap). J2's error reporting should treat a null exception as out of memory.
- **Bytecode trust:** `Engine::from_bytecode` is an `unsafe fn` (since 2026-11-30): `JS_ReadObject` does not validate its input, so only this build's own `to_bytecode` output may be passed. J2's BlobStore cache must key entries by engine build and check their integrity before calling it.
- **S3 toolchain mix:** resolved 2026-12-27: QuickJS's C now comes from ESP-IDF's GCC esp-14.2.0 like the rest (Method).
- **Version:** rquickjs 0.15.0 is out (2026-11-27); this uses 0.14.0, as M0 did.

## Rerun

```sh
# P4: hardware image with JS (size), then the emulator variant in QEMU with an instruction count
MSYS_NO_PATHCONV=1 docker run --rm -v "$(pwd -W):/repo" -v eb-p4-cargo-registry:/opt/rust/cargo/registry \
  -v eb-p4-target:/tmp/eb-target -e FEATURES="measured-set js-bench" -e OUT_DIR=/repo/out/js \
  eb-p4-build bash /repo/scripts/build-firmware.sh
MSYS_NO_PATHCONV=1 docker run --rm -v "$(pwd -W):/repo" -v eb-p4-cargo-registry:/opt/rust/cargo/registry \
  -v eb-p4-target-qemu:/tmp/eb-target -e FEATURES="qemu js-bench" -e OUT_DIR=/repo/out/qemu \
  -e ESP_IDF_SDKCONFIG_DEFAULTS="sdkconfig.defaults;sdkconfig.defaults.qemu" \
  eb-p4-build bash /repo/scripts/build-firmware.sh
EB_QEMU_IMAGE=eb-p4-build JS=1 ICOUNT=0 TIMEOUT=1500 scripts/qemu-p4-hello-blitz.sh "$(pwd -W)/out/qemu/p4-function-ev-esp32p4"

# S3: build, realign scan, JS suite, dashboard golden
FEATURES=js-bench MODES=flash OUT_DIR="$(pwd -W)/out/qemu-s3-browser-js" scripts/qemu-s3-browser.sh

# Host reference
cargo run --release -p embedded-browser-js --features bench --example bench
```
