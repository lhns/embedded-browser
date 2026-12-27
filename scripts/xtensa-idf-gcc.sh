#!/usr/bin/env bash
# The C compiler cc-rs uses for QuickJS-ng on the S3 (CC_xtensa_esp32s3_espidf, set by
# scripts/esp-cc-env.sh): ESP-IDF's own xtensa GCC, the one the firmware is built and linked
# with, not the newer one the esp Rust toolchain puts first on PATH (roadmap
# js-defect-s3-gcc-mismatch). embuild installs it into $ESP_IDF_TOOLS_INSTALL_DIR (custom:<dir>)
# while esp-idf-sys's build script runs, which on a cold cache is at the same time as
# rquickjs-sys's, so wait for it rather than fall back to the other release.
set -euo pipefail
dir=${ESP_IDF_TOOLS_INSTALL_DIR#custom:}
find_gcc() {
  find "$dir" -maxdepth 8 -path '*/esp-idf*' -prune -o \
    -path '*/xtensa-esp-elf/bin/xtensa-esp32s3-elf-gcc' -type f -print 2>/dev/null | sort | tail -n 1
}
gcc=$(find_gcc)
for _ in $(seq 180); do
  [[ -n $gcc ]] && break
  sleep 5
  gcc=$(find_gcc)
done
if [[ -z $gcc ]]; then
  echo "xtensa-idf-gcc: no ESP-IDF xtensa GCC under $dir after 15 min" >&2
  exit 1
fi
exec "$gcc" "$@"
