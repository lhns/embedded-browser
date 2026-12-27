#!/usr/bin/env bash
# Build a board firmware inside its Docker image, write the app image and size reports.
# Runs inside the container (see docs/m0/esp-build-results.md for the docker run commands).
#
# Env: BOARD (default p4-function-ev), CHIP (esp32p4),
#      TARGET (default targets/riscv32imafc-esp-espidf.json, relative to the board dir),
#      TOOLCHAIN (empty = rust-toolchain.toml; "+esp" for the espup Xtensa toolchain),
#      FEATURES (cargo features, e.g. measured-set; default none),
#      NO_DEFAULT_FEATURES (1: build without the board's default features),
#      MAP_REQUIRE (groups of scripts/map-attribution.py that must link something, e.g.
#      "wi-fi mbedtls cert"; checked when the board writes a linker map, see its build.rs),
#      CARGO_TARGET_DIR (default /tmp/eb-target), OUT_DIR (default <repo>/out).
# The source is copied to the container's Linux filesystem first: ESP-IDF's CMake build breaks on
# Windows bind-mount paths and is slow on them.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
board=${BOARD:-p4-function-ev}
chip=${CHIP:-esp32p4}
target=${TARGET:-targets/riscv32imafc-esp-espidf.json}
triple=$(basename "$target" .json)
toolchain=${TOOLCHAIN:-}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/tmp/eb-target}
export MCU=$chip
out=${OUT_DIR:-$repo/out}/$board-$chip
work=/tmp/eb-src

# Copy all of boards/: the board crates patch dependencies from boards/patches. The `js` feature
# path-depends on crates/embedded-browser-js (which inherits from the root manifest, whose members
# are in tools/) and embeds the JS corpus from testpages/js (and testpages/fetched, if fetched);
# the P4 `speed` feature embeds the corpus pages.
mkdir -p "$work/testpages" "$out"
cp -a "$repo/boards" "$repo/Cargo.toml" "$repo/crates" "$repo/tools" "$work/"
cp -a "$repo/testpages/js" "$repo"/testpages/*.html "$work/testpages/"
if [ -d "$repo/testpages/fetched" ]; then cp -a "$repo/testpages/fetched" "$work/testpages/"; fi
cd "$work/boards/$board"
# cc-rs and bindgen settings for QuickJS-ng (the js features).
. "$repo/scripts/esp-cc-env.sh"

# shellcheck disable=SC2086 # $toolchain is empty or one word
cargo $toolchain build --release --locked --target "$target" ${FEATURES:+--features "$FEATURES"} ${NO_DEFAULT_FEATURES:+--no-default-features}
bin=$(cargo $toolchain metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["packages"][0]["name"])')
elf=$CARGO_TARGET_DIR/$triple/release/$bin
cp "$elf" "$out/firmware.elf"
# The bootloader ESP-IDF built from our sdkconfig (chip revision, flash size); espflash would
# otherwise flash its bundled one.
cp "$CARGO_TARGET_DIR/$triple/release/bootloader.bin" "$out/bootloader.bin"

espflash save-image --chip "$chip" --flash-size 16mb --partition-table partitions.csv \
  "$elf" "$out/app.bin" | tee "$out/save-image.txt"

case $chip in
  esp32p4) tools=riscv32-esp-elf ;;
  *) tools=xtensa-$chip-elf ;;
esac
"$tools-size" -A "$elf" > "$out/sections.txt"
# The S3's C must all come from ESP-IDF's GCC, not the esp Rust toolchain's (esp-cc-env.sh).
if [ "$chip" = esp32s3 ]; then
  bash "$repo/scripts/check-gcc-release.sh" "$tools-readelf" "$elf" "$repo/scripts/xtensa-idf-gcc.sh" \
    "$(ls /home/esp/.rustup/toolchains/esp/xtensa-esp-elf/*/xtensa-esp-elf/bin/xtensa-esp32s3-elf-gcc)"
fi
"$tools-nm" -S --size-sort -C "$elf" > "$out/nm.txt"
python3 "$repo/scripts/size-attribution.py" 30 < "$out/nm.txt" > "$out/attribution.txt"
# The linker map: the board's build.rs asks for firmware.map next to the ELF; if ESP-IDF's own
# -Map came later on the command line, the newest map in the release dir is this link's.
map=$CARGO_TARGET_DIR/$triple/release/firmware.map
if [ ! -f "$map" ]; then
  maps=$(find "$CARGO_TARGET_DIR/$triple/release" -maxdepth 6 -name '*.map' -print0 | xargs -0 -r ls -t)
  echo "build-firmware: no firmware.map; maps, newest first:" $maps
  map=$(echo "$maps" | head -1)
fi
map_status=0
if [ -n "$map" ] && [ -f "$map" ]; then
  cp "$map" "$out/firmware.map"
  # shellcheck disable=SC2086 # MAP_REQUIRE is a list of words
  python3 "$repo/scripts/map-attribution.py" "$out/firmware.map" ${MAP_REQUIRE:+--require $MAP_REQUIRE} \
    > "$out/map-attribution.txt" || map_status=$?
elif [ -n "${MAP_REQUIRE:-}" ]; then
  echo "build-firmware: MAP_REQUIRE set but no linker map at $map" >&2
  map_status=1
fi

# The ESP-IDF config the image was built with (the newest esp-idf-sys build of this target dir).
sdk=$(ls -t "$CARGO_TARGET_DIR/$triple"/release/build/esp-idf-sys{-*,/*}/out/sdkconfig 2>/dev/null | head -1 || true)
if [ -n "$sdk" ]; then cp "$sdk" "$out/sdkconfig"; fi
# The component manager's resolved versions (boards with remote components).
cp components_*.lock "$out/" 2>/dev/null || true

echo "== $board ($chip): app image $(stat -c %s "$out/app.bin") bytes"
grep -E '^\.(flash\.text|flash\.rodata|iram0\.text|dram0\.data)|^Total' "$out/sections.txt" || true
sed -n '1,16p' "$out/attribution.txt"
if [ -f "$out/map-attribution.txt" ]; then sed -n '1,24p' "$out/map-attribution.txt"; fi
if [ -f "$out/sdkconfig" ]; then
  grep -E '^CONFIG_(LWIP_DNS_SUPPORT_MDNS_QUERIES|MBEDTLS_CERTIFICATE_BUNDLE|MBEDTLS_CUSTOM_CERTIFICATE_BUNDLE|ESP_WIFI_ENABLED|ESP_HOSTED_.*INTERFACE|SLAVE_IDF_TARGET.*)=' "$out/sdkconfig" || true
fi
exit $map_status
