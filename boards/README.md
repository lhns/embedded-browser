# Boards

Firmware for each board lives in its own directory here. Today: `p4-function-ev`, `s3-qemu-browser` and `s3-qemu-test` (listed below); `s3-box3` and `s3-7in` are planned.
Each board has its own target, toolchain (pinned nightly, ESP-IDF) and `sdkconfig`, so these crates are
excluded from the host workspace (`exclude = ["boards/*"]`) and built in Docker (see ADR 0006).

- `p4-function-ev`: M0 hello-Blitz (Blitz directly, serial timings), for the P4 and, with the
  software-atomics spec, the S3.
- `s3-qemu-test`: test pattern on Espressif QEMU's RGB panel (M0 emulation check).
- `s3-qemu-browser`: the engine (`crates/embedded-browser`) with the ESP adapters
  (`crates/embedded-browser-esp`, also outside the host workspace) on the S3 in QEMU: renders
  `testpages/dashboard.html` at 800x480, from flash or over HTTP (`scripts/qemu-s3-browser.sh`,
  docs/plat/s3-qemu-browser.md).
