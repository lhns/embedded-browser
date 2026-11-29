# JS engine bake-off: pure Rust against QuickJS-ng

Question: can a JavaScript engine written in Rust replace QuickJS-ng for the on-device JS track (J1, ADR 0004)? The owner prefers Rust, so a Rust engine would win if it met the J1 targets. QuickJS-ng via `rquickjs` 0.14 is the baseline and the fallback (`docs/m0/js-spike-results.md`). Date: 2026-11-29. Tools: `tools/js-bakeoff`.

## Short answer

- **No pure-Rust engine meets J1 today. QuickJS-ng stays the engine for J1.**
- **The discriminator was runaway scripts, as expected.** The plan says a page must never OOM-abort the device. Boa, Nova and ViperJS each abort the process on at least one shape of unbounded allocation, and Boa and Nova also overflow the native stack. Brimstone does not compile for 32-bit at all. QuickJS-ng ends every case as a catchable error or a termination.
- **ViperJS is the closest Rust engine, and it still misses J1 on four counts:**
  - its heap budget does not bound real memory, so property growth aborts at a device-like margin, and a BigInt loop ignores the time budget at any margin;
  - it compiles 3.4–5.5x slower than QuickJS-ng, so a 100 KB script needs an estimated 2.6–9 s on the P4;
  - it has no bytecode cache, so the 300 ms cached target cannot be met;
  - it adds about 1.5 MB of code (i686), at the J1 limit; that puts the P4 image at or over its 8 MiB budget and the S3 image over it.
- It is also four months old, has one main author, and its released 0.3.0 does not run on 32-bit targets.
- **Nothing was cross-built for the boards.** No Rust candidate survived the host filters, and the QuickJS-ng P4 port is J1 itself. Flash and P4 timing for QuickJS-ng stay the M0 estimates.

## Candidates

Activity, version and licence are from crates.io, GitHub and the source, checked 2026-11-29. "test262.fyi" is the independent run of 2026-11-29 03:50 UTC on the same total of 53 822 tests (all directories), of git heads rather than the releases tested here: Boa `2d8a534`, Nova `591bf7b` (the same as tested), QuickJS-ng `8e7b152`. Rates in brackets are self-reported.

| engine | version tested | activity | test262 (test262.fyi: all / language / built-ins) | runtime deps | licence | design |
|---|---|---|---|---|---|---|
| QuickJS-ng (baseline) | 0.16.2 via `rquickjs` 0.14.0 | active (rquickjs 0.15.0 released 2026-11-27) | 83.5% / 98.2% / 79.3% (no Intl; 0 of 4 626 Temporal tests, 98.4% of the other built-ins) | C, bundled | MIT | bytecode interpreter, refcount + cycle GC |
| Boa | `boa_engine` 0.22.0 (2026-08-28) | very active (push 2026-11-28), 7.7k stars | 95.5% / 97.9% / 96.0% ([95.60%] in the v0.22 notes) | about 140 crates, ICU4X, temporal_rs | MIT (or Unlicense) | bytecode VM, tracing GC (`boa_gc`) |
| Nova | git `591bf7b` (2026-11-07) | active, 2k stars | 76.8% / 95.4% / 70.5% | about 180 crates: oxc parser, `regex`, `sonic-rs`, `usdt` | MPL-2.0 | data-oriented heap of typed arenas |
| Brimstone | git `cfbea08` (2026-11-13) | active, 1.3k stars; not on crates.io (the `brimstone` crate there is an unrelated reservation) | not listed ([>97% of the language]) | ICU4X, temporal_rs, jemalloc, an indexmap fork (git) | MIT | V8-Ignition-style VM, compacting semispace GC |
| ViperJS | git `6a25ec4` (2026-10-26); 0.3.0 on crates.io | created 2026-07-27, 22 stars, 554 of 556 commits by one author | not listed ([86.44%, 80 524 of 93 161]) | none | MIT OR Apache-2.0 | bytecode VM, mark-sweep over arena slots, heap/time/step budgets |
| Yavashark | git, unpublished | active, 120 stars | not listed ([~81% incl. intl, staging]) | swc parser and transforms | MIT | tree-walking interpreter by default |

Not shortlisted: the `javascript` crate (0.3.5, "support is still incomplete") and Starlight (the crate of that name is now an unrelated HDL tool). Kiesel and Porffor are not Rust. Yavashark was rejected on paper: no heap, time or depth limit anywhere in its source, and its default tree-walking interpreter recurses on the native stack.

## Filters

All Rust candidates use std and none has a JIT.

### Runaway scripts

- **Method:** one probe binary per engine (`tools/js-bakeoff/<engine>`, release, `opt-level = "s"`), with every case in its own process.
  - Each probe runs under a global allocator that refuses (returns null) past a cap.
  - The engine gets its own limits where it has the knob: a heap limit below the cap, a 2 s time limit and a 192 KB JS stack limit, on a 256 KB thread (the plan's engine stack).
  - The cases are unbounded growth of objects, numbers, properties, a Map, strings by doubling, `repeat`, `join`, `concat`, BigInt squaring and `apply` with 1e7 arguments, plus a 1e8-element array and a 1 GB `ArrayBuffer`. There are also an endless loop, the same inside `try`/`catch`, catastrophic regex backtracking, JS recursion, source nested 100 000 deep, and deep `JSON.parse`/`JSON.stringify`. Every allocation case has a `catch` variant.
  - **Two margins:** a device-like one (4 MB engine budget, 6 MB cap) and a loose one (16 MB, 48 MB).
- **Pass:** the case ends as a JS error, or as a termination the host sees, and the process survives.
  - Afterwards, a fresh engine in the same process must work and memory must return to the baseline.
  - On the device `panic-strategy` is `abort` (both target specs), so a panic counts as an abort.

| engine | result | aborts or hangs |
|---|---|---|
| QuickJS-ng | **pass, every case, both margins** | none. OOM is an `InternalError` (or `null` when even the error cannot be allocated); loops and regex end at the interrupt handler; depth ends at `set_max_stack_size` |
| Boa 0.22 | fail | aborts ("memory allocation of N bytes failed") on object, string and array growth, as the only limits are a per-frame loop count, a recursion depth and a VM stack size; there is no heap limit or interrupt hook. At the 6 MB cap every growth case except `ArrayBuffer` aborts. Native stack overflow on nested source and on deep `JSON.stringify`. Regex backtracking hangs (killed after 60 s). Dropping a `Context` does not return its memory: 0.3–1.9 MB stays allocated after each case |
| Nova `591bf7b` | fail | no interrupt hook: both loops hang. Native stack overflow on recursion (its depth check is a fixed 3 500 frames), nested source and deep JSON. String doubling aborts. At the 6 MB cap, object, property, Map, `repeat` and BigInt growth abort too, and a steady allocation loop panics; only array and `ArrayBuffer` growth fail cleanly (fallible reservation). Idle heap alone is 2.0 MB |
| Brimstone `cfbea08` | does not build for 32-bit | `MAX_HEAP_SIZE = 4 * GIGABYTE_BYTES` overflows `usize` (the heap is aligned to its maximum size so pointers can be masked), as does `MAX_ARRAY_BUFFER_SIZE = 1 << 32`. jemalloc is a hard dependency off MSVC. It pins Rust 1.100 (`rust-toolchain.toml`), newer than the esp 1.95 toolchain |
| ViperJS 0.3.0 | fail | aborts on string and array growth. On wasm32 and i686, nearly every script throws "a value that will not print" and `1+1` prints empty, while the same code works on x86_64 |
| ViperJS `6a25ec4` | **fail at both margins** | a BigInt-squaring loop ignores the 2 s time budget at both margins (killed after 60 s): one long built-in call is not interruptible, as DR-0022 says. The heap budget does not bound real memory: DR-0013's budget is an estimate, checked every 1 000 instructions, that leaves out property storage. Growing one object's properties peaked at 28 MB on a 16 MB budget (wasm32) and aborts at 4 MB/6 MB (`hashbrown` allocation failure). After a caught budget error the engine stays unusable: the `catch` block itself fails, where QuickJS-ng's runs; a fresh engine works and memory returns to the baseline |

The raw outputs are in `tools/js-bakeoff/results/`.

Verdict per candidate:

- **Boa:** Boa has no heap limit or interrupt hook, so unbounded allocation aborts the process.
- **Nova:** Nova has no interrupt hook and no heap limit, and deep recursion overflows the native stack.
- **Brimstone:** Brimstone does not compile for 32-bit targets: its heap is aligned to a 4 GiB maximum size.
- **ViperJS:** ViperJS aborts on one allocation shape at a device-like margin, compiles 3.4–5.5x slower than QuickJS-ng, has no bytecode cache and adds about 1.5 MB of code.

### Builds

- **wasm32-wasip1** (1.95 toolchain): Boa 0.22 and ViperJS build, and ViperJS also builds for i686. Nova does not: its `usdt` tracing dependency pulls `thread-id`, which has no wasm32 implementation (a fork would have to drop the probes). Brimstone does not either (above).
- `nova_vm` 1.0.0 from crates.io no longer builds with default features: `temporal_rs` 0.1.2 uses `icu_calendar`'s unstable API, which 2.4 broke. Git main pins its dependencies and builds, so a Nova dependency would be a git one.
- **ESP targets were not attempted.** No candidate passed the runaway filter, so there was no reason to cross-build one (P4 `riscv32imafc-esp-espidf`, S3 Xtensa, realign scan). ViperJS has no dependencies and is plain std, so a build would probably succeed, but that would not change the result.

### Licences (cargo deny with the repo's `deny.toml`)

- **Boa 0.22 and ViperJS 0.3.0 (crates.io):** `licenses ok, sources ok` for their full trees, run in their probe crates. ViperJS has no dependencies, so its git main has the same licence result.
- **Nova:** MPL-2.0, on ADR 0005's list. Its tree was not run through cargo deny once Nova failed the runaway filter.
- **Git dependencies:** Nova, Brimstone and ViperJS `6a25ec4` are git dependencies outside `github.com/lhns`. In the workspace they would need an lhns fork (ADR 0008).
  - The probes are separate workspaces under `tools/js-bakeoff`, so none of this touches the root `Cargo.lock` or the CI deny job.

## Measurements (QuickJS-ng against the closest Rust engine)

These are host measurements; the ESP rows say where they come from.

| | QuickJS-ng | ViperJS `6a25ec4` | J1 target |
|---|---|---|---|
| **flash added** | 0.72 MB i686 (`-Os`, M0); est. **0.55–0.75 MB** on P4 (M0, from rv32imafc objects) | **1.55 MB** i686, 1.66 MB wasm32 (fat LTO, `opt-level = "s"`, stripped, against the same I/O without an engine). Not measured on the P4; QuickJS-ng's rv32/i686 ratio (0.74–1.0) would give 1.15–1.55 MB | +≤1.5 MB |
| P4 image (est. 6.9 MiB with Wi-Fi/TLS/HTTP) | 7.4–7.6 MiB (est.), **fits 8 MiB** | 8.0–8.4 MiB (est.), **at or over 8 MiB** | ≤8 MiB budget |
| S3 image (7.16 MiB) | 7.7–7.9 MiB (est., from the rv32 figure; Xtensa not measured), **fits, with 0.1–0.3 MiB left** | 8.3–8.6 MiB (est.), **does not fit** | ≤8 MiB budget |
| **idle heap** (runtime + full context) | 152 KB i686 (M0); 168 KB x86_64 | **569 KB wasm32**; 673 KB x86_64 | ≤1 MB |
| peak heap evaluating the 60 KB stub DOM, x86_64 | 1.46 MB | 5.71 MB | — |
| peak heap of a loop allocating 3e6 short-lived objects (2 s), any budget | 180 KB | about 4 MB (the collector's default threshold) | — |
| corpus peak (htmx) | 936 KB i686 (M0) | not measured (no corpus port, see below) | — |
| **compile only, 104 KB** (2× htmx, each in its own function), x86_64 host, min of 5 | **29 ms** | **106 ms** | — |
| htmx compile (52 KB), x86_64 | 11.0–11.9 ms | 56–60 ms | — |
| petite-vue compile (17 KB), x86_64 | 5.7–6.9 ms | 19–24 ms | — |
| **100 KB cold load on P4** (M0's i686 figure × the 20–75x derate) | **0.7–2.5 s** (M0) | **2.6–9 s** (QuickJS-ng × 3.7, the 104 KB ratio) | ≤3 s |
| **bytecode cache** | yes: stripped bytecode via `JS_WriteObject`/`JS_ReadObject`, 10–30x faster than compiling; htmx ≈ 20–70 ms on the P4 (M0) | **none**: no serialisable chunk in the API, so a cached load costs the same as a cold one | ≤300 ms cached |
| runaway scripts | pass | fail (see above) | never OOM-abort (plan) |
| ES coverage | 83.5% test262.fyi (98.2% language) | [86.44%] self-reported, not on test262.fyi | — |
| licence | MIT | MIT OR Apache-2.0, no dependencies | ADR 0005/0008 |

Notes on the measurements:

- **Idle heap:** the probes count every byte through the global allocator (QuickJS-ng gets the Rust allocator through `rquickjs`'s `allocator` feature). wasm32 runs under Node's WASI with `tools/measure/wasi-run.mjs`.
  - QuickJS-ng's C does not build for wasm32 here (no wasi-sdk), so its 32-bit idle figure is M0's i686 number. This is i686 against wasm32; both are 32-bit layouts.
  - For the refuted engines, idle heap at x86_64 is Boa 300 KB and Nova 2.01 MB.
- **Compile:** QuickJS-ng is measured with `JS_EVAL_FLAG_COMPILE_ONLY`, ViperJS with its public `parser::parse_script` plus `compile::compile_script`. Both binaries have the same profile, on the same shared host and in the same session. Read the timings as ±40%, as in M0.
  - The ratio (3.4–5.5x over the three inputs) is the robust part. The P4 figure scales M0's QuickJS range by it, so it carries M0's derate uncertainty too. No P4 instruction count was taken.
- **Flash:** ViperJS's 1.55 MB is the same with/without-binary method as M0's 0.72 MB for QuickJS-ng. Both are i686, but ViperJS is on Windows and QuickJS-ng on Linux.
  - Board fits add these deltas to the current images: P4 6.9 MiB with Wi-Fi/TLS/HTTP (estimated), S3 7.16 MiB. Budgets are unchanged.
- **No corpus port:** the stub DOM evaluates in ViperJS and returns its control object, so a port of the M0 harness is feasible. It was not done, because ViperJS had already failed the runaway, flash and cached-load criteria.

## Recommendation

- **Keep QuickJS-ng via `rquickjs` for J1**, and un-park J1 as planned. It passes every runaway case, fits both boards, and is the only candidate with a bytecode cache, which the 300 ms target needs.
- **The Rust preference is better served at the edges.**
  - The DOM bindings, web APIs, event loop and `BlobStore` bytecode cache (J2) are Rust in any case, with `rquickjs` as the only C.
  - J1 can keep the engine behind a small trait, so a Rust engine can replace it later.
- **Revisit ViperJS (or a fork) when these hold:**
  - every allocation is charged to the budget up front, including property storage;
  - long built-ins check the budget (BigInt, sort, string building);
  - it can serialise compiled chunks;
  - compile speed is within about 2x of QuickJS-ng;
  - flash is under about 1 MB.
- None of these are small, and a fork would carry an engine with one main author. Boa would need a fallible-allocation and heap-limit layer across `boa_gc`, plus fixes for deep recursion in the parser and JSON. That is a larger fork than ViperJS's.

## Rerun

From the repo root in Git Bash on Windows (the scripts call `.exe` probes). Each probe is its own workspace, so the root `Cargo.lock` is untouched:

```sh
RUNNER=tools/measure/wasi-run.mjs bash tools/js-bakeoff/run_all.sh     # builds probes, writes tools/js-bakeoff/results/
tools/js-bakeoff/viperjs/target/release/probe-viperjs.exe compile testpages/js/htmx/htmx.min.js
tools/js-bakeoff/quickjs/target/release/probe-quickjs.exe compile testpages/js/htmx/htmx.min.js
(cd tools/js-bakeoff/size-viperjs && cargo build --release --target i686-pc-windows-msvc)   # with.exe - without.exe
```

The 104 KB input is `htmx.min.js` twice, each copy wrapped in `(function(){ ... });`.
