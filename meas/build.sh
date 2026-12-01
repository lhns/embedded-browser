#!/usr/bin/env bash
# Inside eb-s3: build boards/s3-qemu-browser with $FEATURES, write the image and symbol sizes to /out.
set -euo pipefail
export CARGO_TARGET_DIR=/cache/browser-target CARGO_HOME=/cache/cargo CARGO_REGISTRIES_CRATES_IO_PROTOCOL=sparse
export ESP_IDF_TOOLS_INSTALL_DIR=custom:/cache/embuild XDG_CACHE_HOME=/cache/xdg
git config --global --add safe.directory '*'
[[ -f /home/esp/export-esp.sh ]] && . /home/esp/export-esp.sh
. /src/scripts/esp-cc-env.sh
rm -rf /cache/src && mkdir -p /cache/src/testpages
cp -a /src/Cargo.toml /src/crates /src/boards /src/tools /cache/src/
cp /src/testpages/*.html /cache/src/testpages/; cp -a /src/testpages/js /cache/src/testpages/
cd /cache/src/boards/s3-qemu-browser
cargo build --release ${FEATURES:+--features "$FEATURES"}
ELF=$CARGO_TARGET_DIR/xtensa-esp32s3-espidf/release/s3-qemu-browser
T=$(dirname "$(ls /home/esp/.rustup/toolchains/esp/xtensa-esp-elf/*/xtensa-esp-elf/bin/xtensa-esp32s3-elf-nm)")/xtensa-esp32s3-elf
espflash save-image --chip esp32s3 --flash-size 16mb --partition-table partitions.csv "$ELF" /out/app.bin > /out/save-image.txt
stat -c %s /out/app.bin > /out/size.txt
"$T-nm" -S --size-sort -C "$ELF" > /out/nm.txt
"$T-size" -A "$ELF" > /out/sections.txt
python3 /src/scripts/size-attribution.py 40 < /out/nm.txt > /out/attribution.txt
"$T-objdump" -d "$ELF" | python3 /src/meas/callers.py JS_ComputeMemoryUsage JS_DumpMemoryUsage _vfprintf_r _svfprintf_r __ssvfiscanf_r _vfiprintf_r _svfiprintf_r printf fprintf snprintf vsnprintf sscanf _printf_r _fprintf_r _snprintf_r _vsnprintf_r _sscanf_r > /out/callers.txt
echo "image $(cat /out/size.txt) bytes, left $(( 8388608 - $(cat /out/size.txt) ))"
