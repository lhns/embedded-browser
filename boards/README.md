# Boards

Firmware for each board lives in its own directory here. Today: `p4-function-ev`, `p4-function-ev-real`, `p4-qemu-browser`, `s3-qemu-browser`, `s3-real` and `s3-qemu-test` (listed below); `s3-box3` is planned.
Each board has its own target, toolchain (pinned nightly, ESP-IDF) and `sdkconfig`, so these crates are
excluded from the host workspace (`exclude = ["boards/*"]`) and built in Docker (see ADR 0006).

- `p4-function-ev`: M0 hello-Blitz (Blitz directly, serial timings), for the P4 and, with the
  software-atomics spec, the S3.
- `s3-qemu-test`: test pattern on Espressif QEMU's RGB panel (M0 emulation check).
- `s3-qemu-browser`: the engine (`crates/embedded-browser`) with the ESP adapters
  (`crates/embedded-browser-esp`, also outside the host workspace) on the S3 in QEMU: renders
  `testpages/dashboard.html` at 800x480, from flash, over HTTP or HTTPS, and (`js-corpus`) the JS
  corpus on live connections (`scripts/qemu-s3-browser.sh`, docs/plat/s3-qemu-browser.md).
- `s3-real`, `p4-function-ev-real`: the firmware as it would ship (engine, JS, Wi-Fi, HTTPS, EspNet,
  panel, GT911), compile-only and size-gated: what the flash budget measures
  (docs/plat/firmware-size.md). They share `shared-real/app.rs`. The S3 boards share their
  limits (`shared-real/s3_budget.rs`), the P4 boards theirs (`shared-real/p4_budget.rs`).
- `p4-qemu-browser`: the HTTPS test and the JS corpus on the P4 in QEMU (OpenCores Ethernet), test
  only; it shares `shared-qemu/eth.rs`, `tls.rs` and `corpus.rs` with `s3-qemu-browser`.
