#!/usr/bin/env bash
# Build boards/s3-qemu-browser (the engine on the S3, software-atomics target) in Docker, scan it
# for stack realignment, boot it in Espressif's QEMU and compare the panel screendump with the
# golden. Runs QEMU once per mode:
#   flash  no HTTP server: the firmware renders the copy of testpages/dashboard.html in flash
#   http   the script serves testpages/ on the container's port 8000; the firmware fetches the
#          page over QEMU's user network (OpenCores Ethernet) and renders that
#   https  (FEATURES=https-test) the same over TLS from port 8443: the script makes a throwaway
#          test CA and server certificate (out/tls, never committed), the build adds the CA to the
#          certificate bundle (sdkconfig.defaults.tls-test), the firmware logs the heap during
#          the handshake and tries eb-test.local through an mDNS responder
#   corpus (FEATURES=js-corpus) the JS corpus through the real script host against live HTTP,
#          WebSocket and EventSource from scripts/qemu-corpus-server.py (ports 8101-8105); the
#          run needs "eb: corpus: done" with 0 failed and the committed items (dashboard, htmx,
#          petite-vue) passed. Tasmota and esphome are skipped unless fetched
#          (tools/js-spike/fetch_corpus.py). No screenshot.
# The others must match the same golden.
#
#   scripts/qemu-s3-browser.sh                  build, run both modes, compare
#   scripts/qemu-s3-browser.sh --update-golden  write the golden from the flash run
#
# Env: EB_S3_IMAGE (default eb-s3:dev; built from docker/s3.Dockerfile if missing),
#      EB_S3_CACHE (volume or host dir for target dir, ESP-IDF tools, cargo registry; default eb-s3-cache),
#      OUT_DIR (default out/qemu-s3-browser), MODES (default "flash http"), FUZZ (per-channel %, default 2),
#      MAX_DIFF_PX (default 0.1% of pixels), READY_TIMEOUT (s, default 900),
#      FEATURES (cargo features of the board, e.g. js, js-bench or https-test; default none). With js the
#      firmware runs the stack probe page's scripts first, and the run needs its log line; with
#      js-bench it also runs the JS measurements before that, and the run needs "js: done". With
#      store-fat the browser's store is mounted (the flash partition: QEMU has no SD slot) and the
#      run needs its "eb: store: flash cap" and "eb: store: self-test ok" lines (a write from the engine thread, which rebooted the S3 before the store had its own thread).
set -euo pipefail

IMAGE=${EB_S3_IMAGE:-eb-s3:dev}
FW=boards/s3-qemu-browser
GOLDEN=$FW/golden/dashboard-800x480.png

if [[ ${1:-} != --inner ]]; then
  ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && { pwd -W 2>/dev/null || pwd; })
  OUT_DIR=${OUT_DIR:-$ROOT/out/qemu-s3-browser}
  mkdir -p "$OUT_DIR" && chmod 777 "$OUT_DIR"
  if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
    docker build -f "$ROOT/docker/s3.Dockerfile" -t "$IMAGE" "$ROOT/docker"
  fi
  sdkconfig=
  if [[ " ${MODES:-} " == *" https "* ]]; then
    # The per-run test CA and server certificate; the CA goes into the test image only.
    "$ROOT/scripts/tls-test-certs.sh" "$OUT_DIR/tls"
    sdkconfig="sdkconfig.defaults;sdkconfig.defaults.tls-test"
  fi
  # MSYS_NO_PATHCONV stops Git Bash on Windows from rewriting the container paths.
  MSYS_NO_PATHCONV=1 docker run --rm --name "${EB_S3_NAME:-eb-s3-browser-$$}" \
    -v "$ROOT":/src:ro -v "$OUT_DIR":/out -v "${EB_S3_CACHE:-eb-s3-cache}":/cache \
    ${CARGO_BUILD_JOBS:+-e CARGO_BUILD_JOBS -e CMAKE_BUILD_PARALLEL_LEVEL="$CARGO_BUILD_JOBS"} -e MODES="${MODES:-flash http}" -e FUZZ="${FUZZ:-2}" -e READY_TIMEOUT="${READY_TIMEOUT:-900}" \
    -e FEATURES="${FEATURES:-}" ${sdkconfig:+-e ESP_IDF_SDKCONFIG_DEFAULTS="$sdkconfig"} \
    ${MAX_DIFF_PX:+-e MAX_DIFF_PX="$MAX_DIFF_PX"} ${CI:+-e CI=1} \
    "$IMAGE" bash /src/scripts/qemu-s3-browser.sh --inner "${1:-}" && status=0 || status=$?
  if [[ ${1:-} == --update-golden && -f $OUT_DIR/flash/screen.png ]]; then
    mkdir -p "$ROOT/$(dirname $GOLDEN)" && cp "$OUT_DIR/flash/screen.png" "$ROOT/$GOLDEN"
    echo "golden updated: $GOLDEN"
  fi
  [[ -f $OUT_DIR/Cargo.lock ]] && cp "$OUT_DIR/Cargo.lock" "$ROOT/$FW/Cargo.lock" || true
  exit $status
fi

# ---- inside the container ----
UPDATE=${2:-}
export CARGO_TARGET_DIR=/cache/browser-target
export CARGO_HOME=/cache/cargo   # registry cache; the toolchain proxies stay on PATH from ~/.cargo/bin
export CARGO_REGISTRIES_CRATES_IO_PROTOCOL=sparse
export ESP_IDF_TOOLS_INSTALL_DIR=custom:/cache/embuild
export XDG_CACHE_HOME=/cache/xdg
git config --global --add safe.directory '*'
# LIBCLANG_PATH for the esp clang (Xtensa), then cc-rs and bindgen settings for QuickJS (js features).
[[ -f /home/esp/export-esp.sh ]] && . /home/esp/export-esp.sh
. /src/scripts/esp-cc-env.sh

# The board path-depends on crates/ (which inherit from the root manifest, whose members are in
# tools/) and includes a test page, so copy those too, to the container's file system. -a keeps
# the mtimes, so unchanged path crates are not rebuilt.
rm -rf /cache/src && mkdir -p /cache/src/testpages
cp -a /src/Cargo.toml /src/crates /src/boards /src/tools /cache/src/
cp /src/testpages/*.html /cache/src/testpages/
# The JS corpus (js-bench), and the fetched third-party scripts if present (never in CI).
cp -a /src/testpages/js /cache/src/testpages/
if [[ -d /src/testpages/fetched ]]; then
  mkdir -p /cache/src/testpages/fetched
  cp -a /src/testpages/fetched/tasmota /src/testpages/fetched/esphome-v1 /cache/src/testpages/fetched/ 2>/dev/null || true
fi
cd /cache/src/$FW

t_build=$(date +%s)
# Not --locked: the board path-depends on the core crate, so a new core dependency must not break
# this job. Cargo keeps the locked versions and only adds what is missing; the updated lockfile is
# copied back to the repo (commit it).
cargo build --release ${FEATURES:+--features "$FEATURES"}
echo "build: $(( $(date +%s) - t_build )) s"
cp Cargo.lock /out/Cargo.lock

REL=$CARGO_TARGET_DIR/xtensa-esp32s3-espidf/release
ELF=$REL/s3-qemu-browser
TOOLS=$(dirname "$(ls /home/esp/.rustup/toolchains/esp/xtensa-esp-elf/*/xtensa-esp-elf/bin/xtensa-esp32s3-elf-nm)")
cp "$ELF" /out/firmware.elf
# Size attribution: Rust crates from the symbols, C libraries (Wi-Fi, mbedTLS, the certificate
# bundle, lwIP, ...) from the linker map (build.rs writes it next to the ELF).
"$TOOLS/xtensa-esp32s3-elf-nm" -S --size-sort -C "$ELF" > /out/nm.txt
python3 /src/scripts/size-attribution.py 30 < /out/nm.txt > /out/attribution.txt
MAP=$REL/firmware.map
if [[ ! -f $MAP ]]; then
  # ESP-IDF's own -Map may have come later on the command line: take the newest map.
  maps=$(find "$REL" -maxdepth 6 -name '*.map' -print0 | xargs -0 -r ls -t)
  echo "no firmware.map; maps, newest first:" $maps
  MAP=$(echo "$maps" | head -1)
fi
cp "$MAP" /out/firmware.map
python3 /src/scripts/map-attribution.py /out/firmware.map > /out/map-attribution.txt
sed -n '1,20p' /out/map-attribution.txt
sdk=$(ls -t "$CARGO_TARGET_DIR"/xtensa-esp32s3-espidf/release/build/esp-idf-sys{-*,/*}/out/sdkconfig 2>/dev/null | head -1 || true)
if [[ -n $sdk ]]; then
  cp "$sdk" /out/sdkconfig
  grep -E '^CONFIG_(LWIP_DNS_SUPPORT_MDNS_QUERIES|MBEDTLS_CERTIFICATE_BUNDLE|MBEDTLS_CUSTOM_CERTIFICATE_BUNDLE.*)=' /out/sdkconfig || true
fi
# QuickJS's C from ESP-IDF's GCC, not the esp Rust toolchain's (esp-cc-env.sh).
bash /src/scripts/check-gcc-release.sh "$TOOLS/xtensa-esp32s3-elf-readelf" "$ELF" /src/scripts/xtensa-idf-gcc.sh \
  "$TOOLS/xtensa-esp32s3-elf-gcc"
"$TOOLS/xtensa-esp32s3-elf-objdump" -d --no-show-raw-insn "$ELF" | python3 /src/scripts/scan-xtensa-realign.py
espflash save-image --chip esp32s3 --flash-size 16mb --partition-table partitions.csv "$ELF" /out/app.bin \
  | tee /out/save-image.txt
# QEMU does not model the SAR ADC; neutralise the esp_adc boot constructor in the emulator image only.
python3 /src/scripts/qemu-patch-adc.py "$TOOLS/xtensa-esp32s3-elf-nm" "$ELF" /out/firmware.qemu.elf
espflash save-image --chip esp32s3 --merge --flash-size 16mb \
  --bootloader "$REL/bootloader.bin" --partition-table partitions.csv /out/firmware.qemu.elf /out/flash.bin

# Headless: -display none stalls the RGB panel driver, so use SDL with the dummy video driver.
export SDL_VIDEODRIVER=dummy
status=0
for mode in $MODES; do
  out=/out/$mode && mkdir -p $out && rm -f $out/*
  SPID=
  if [[ $mode == http ]]; then
    python3 -m http.server 8000 --bind 127.0.0.1 --directory /src/testpages >$out/http.log 2>&1 &
    SPID=$!
    expect="eb: loading http://10.0.2.2:8000/dashboard.html"
  elif [[ $mode == https ]]; then
    # Plain HTTP too: the firmware's baseline fetch for the TLS heap figures.
    python3 -m http.server 8000 --bind 127.0.0.1 --directory /src/testpages >$out/http.log 2>&1 &
    SPID=$!
    python3 /src/scripts/qemu-tls-servers.py /src/testpages /out/tls/server.pem /out/tls/server.key >$out/https.log 2>&1 &
    SPID="$SPID $!"
    expect="eb: loading https://10.0.2.2:8443/dashboard.html"
  elif [[ $mode == corpus ]]; then
    python3 /src/scripts/qemu-corpus-server.py /src/testpages >$out/corpus-server.log 2>&1 &
    SPID=$!
    expect="eb: loading flash:///dashboard.html"
  else
    expect="eb: loading flash:///dashboard.html"
  fi
  MON=/tmp/qemu-mon-$mode.sock
  rm -f "$MON"
  qemu-system-xtensa -machine esp32s3 -m 8M \
    -global driver=ssi_psram,property=is_octal,value=true \
    -drive file=/out/flash.bin,if=mtd,format=raw \
    -nic user,model=open_eth \
    -display sdl -serial file:$out/serial.log \
    -monitor unix:$MON,server,nowait &
  QPID=$!
  t_boot=$(date +%s)
  for ((i = 0; i < READY_TIMEOUT * 10; i++)); do
    grep -q '^READY' $out/serial.log 2>/dev/null && break
    grep -q 'Guru Meditation\|panicked' $out/serial.log 2>/dev/null && { sleep 3; break; }
    kill -0 $QPID 2>/dev/null || break
    sleep 0.1
  done
  echo "== $mode: $(( $(date +%s) - t_boot )) s wall-clock to READY"
  tr -d '\r' < $out/serial.log | grep -E '^(eb:|js:|READY)|Guru|panic|Backtrace' || true
  if grep -q '^READY' $out/serial.log; then
    sleep 1 # let the display refresh run once more
    python3 - "$MON" $out/screen.ppm <<'PY'
import socket, sys, time
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(5)
time.sleep(0.3)
s.sendall(f"screendump {sys.argv[2]}\n".encode()); time.sleep(1)
s.sendall(b"quit\n")
PY
  fi
  kill $QPID 2>/dev/null || true
  wait $QPID 2>/dev/null || true
  # shellcheck disable=SC2086 # one or two pids
  [[ -n $SPID ]] && kill $SPID 2>/dev/null || true
  [[ $mode == https ]] && { grep -E '^(https|mdns):' $out/https.log || true; }
  if [[ $mode == corpus ]]; then
    echo "-- corpus server log"; cat $out/corpus-server.log
    tr -d '\r' < $out/serial.log | grep -E '^eb: corpus' > $out/corpus.txt || true
    # Still alive after the corpus: the dashboard flow that follows reached READY, no crash.
    grep -q '^READY' $out/serial.log || { echo "corpus: no READY after the corpus"; status=1; }
    ! grep -qE 'Guru Meditation|panicked at|abort\(\) was called' $out/serial.log \
      || { echo "corpus: the firmware crashed"; status=1; }
    grep -q '^eb: corpus: done, [0-9]* passed, 0 failed' $out/corpus.txt \
      || { echo "corpus: not done, or an item failed"; status=1; }
    # Tasmota and ESPHome are required whenever their scripts were fetched.
    items="dashboard htmx petite-vue"
    [[ -f /src/testpages/fetched/tasmota/root.js ]] && items="$items tasmota"
    [[ -f /src/testpages/fetched/esphome-v1/www.js ]] && items="$items esphome-v1"
    for item in $items; do
      grep -q "^eb: corpus $item: ok," $out/corpus.txt || { echo "corpus: $item did not pass"; status=1; }
    done
    continue
  fi
  if [[ ! -f $out/screen.ppm ]]; then echo "$mode: no READY"; status=1; continue; fi
  # Reboot on the same flash image: the files the first boot left must be indexed at the next
  # mount (a store that came up empty every time would lose the compiled code and the cache).
  if [[ $FEATURES == *store-fat* && $mode == flash ]]; then
    if ! tr -d '\r' < $out/serial.log | grep -qx 'eb: store: flash: 0 entries at mount'; then
      echo "$mode: first boot did not mount an empty store"; status=1
    fi
    qemu-system-xtensa -machine esp32s3 -m 8M       -global driver=ssi_psram,property=is_octal,value=true       -drive file=/out/flash.bin,if=mtd,format=raw       -nic user,model=open_eth -display sdl -serial file:$out/serial-reboot.log &
    QPID=$!
    for ((i = 0; i < READY_TIMEOUT * 10; i++)); do
      grep -q 'entries at mount' $out/serial-reboot.log 2>/dev/null && break
      kill -0 $QPID 2>/dev/null || break
      sleep 0.1
    done
    kill $QPID 2>/dev/null || true
    wait $QPID 2>/dev/null || true
    tr -d '\r' < $out/serial-reboot.log | grep -E 'entries at mount' || true
    if tr -d '\r' < $out/serial-reboot.log | grep -qE '^eb: store: flash: [1-9][0-9]* entries at mount$'; then
      echo "$mode: store kept its entries across the reboot"
    else
      echo "$mode: store empty after reboot"; status=1
    fi
  fi
  tr -d '\r' < $out/serial.log | grep -qxF "$expect" || { echo "$mode: expected '$expect'"; status=1; }
  if [[ $FEATURES == *js-bench* ]] && ! grep -q '^js: done' $out/serial.log; then
    echo "$mode: no 'js: done' line"; status=1
  fi
  # The store layer mounted the flash partition (QEMU has no SD slot: ADR 0024).
  if [[ $FEATURES == *store-fat* ]] && ! grep -q '^eb: store: flash cap [0-9]* bytes' $out/serial.log; then
    echo "$mode: no 'eb: store: flash cap' line"; status=1
  fi
  # A write, a read and a remove from the engine thread, through the flash tier's own thread.
  if [[ $FEATURES == *store-fat* ]] && ! grep -q '^eb: store: self-test ok' $out/serial.log; then
    echo "$mode: no 'eb: store: self-test ok' line"; status=1
  fi
  # The script host ran the stack probe page's click handler (docs/js/j2-design.md, section 1).
  if [[ $FEATURES == *js* ]] && ! grep -q 'eb: log Info: probe: recursion' $out/serial.log; then
    echo "$mode: no stack probe line"; status=1
  fi
  convert $out/screen.ppm $out/screen.png
  [[ $UPDATE == --update-golden ]] && continue
  [[ -f /src/$GOLDEN ]] || { echo "no golden at $GOLDEN (run with --update-golden)"; status=1; continue; }
  total=$(identify -format '%[fx:w*h]' $out/screen.png)
  max=${MAX_DIFF_PX:-$(( total / 1000 ))}
  diff_px=$(compare -metric AE -fuzz "${FUZZ}%" $out/screen.png /src/$GOLDEN $out/diff.png 2>&1 || true)
  echo "$mode: differing pixels: $diff_px / $total (max $max)"
  if [[ ${diff_px%% *} =~ ^[0-9]+$ && ${diff_px%% *} -le $max ]]; then
    echo "$mode: screenshot matches golden"
  else
    echo "$mode: screenshot differs from golden"; status=1
  fi
done
exit $status
