#!/usr/bin/env bash
# Build boards/s3-qemu-browser (the engine on the S3, software-atomics target) in Docker, scan it
# for stack realignment, boot it in Espressif's QEMU and compare the panel screendump with the
# golden. Runs QEMU once per mode:
#   flash  no HTTP server: the firmware renders the copy of testpages/dashboard.html in flash
#   http   the script serves testpages/ on the container's port 8000; the firmware fetches the
#          page over QEMU's user network (OpenCores Ethernet) and renders that
# Both must match the same golden.
#
#   scripts/qemu-s3-browser.sh                  build, run both modes, compare
#   scripts/qemu-s3-browser.sh --update-golden  write the golden from the flash run
#
# Env: EB_S3_IMAGE (default eb-s3:dev; built from docker/s3.Dockerfile if missing),
#      EB_S3_CACHE (volume or host dir for target dir, ESP-IDF tools, cargo registry; default eb-s3-cache),
#      OUT_DIR (default out/qemu-s3-browser), MODES (default "flash http"), FUZZ (per-channel %, default 2),
#      MAX_DIFF_PX (default 0.1% of pixels), READY_TIMEOUT (s, default 900),
#      FEATURES (cargo features of the board, e.g. js or js-bench; default none). With js the
#      firmware runs the stack probe page's scripts first, and the run needs its log line; with
#      js-bench it also runs the JS measurements before that, and the run needs "js: done".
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
  # MSYS_NO_PATHCONV stops Git Bash on Windows from rewriting the container paths.
  MSYS_NO_PATHCONV=1 docker run --rm --name "eb-s3-browser-$$" \
    -v "$ROOT":/src:ro -v "$OUT_DIR":/out -v "${EB_S3_CACHE:-eb-s3-cache}":/cache \
    -e MODES="${MODES:-flash http}" -e FUZZ="${FUZZ:-2}" -e READY_TIMEOUT="${READY_TIMEOUT:-900}" \
    -e FEATURES="${FEATURES:-}" \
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
    python3 /src/scripts/qemu-stream-server.py >$out/stream-server.log 2>&1 &
    SSPID=$!
    expect="eb: loading http://10.0.2.2:8000/dashboard.html"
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
  [[ -n $SPID ]] && kill $SPID $SSPID 2>/dev/null || true
  if [[ $mode == http ]]; then
    for t in sse ws; do
      tr -d '\r' < $out/serial.log | grep -qxF "eb: stream $t: ok" || { echo "$mode: stream $t test failed"; status=1; }
    done
  fi
  if [[ ! -f $out/screen.ppm ]]; then echo "$mode: no READY"; status=1; continue; fi
  tr -d '\r' < $out/serial.log | grep -qxF "$expect" || { echo "$mode: expected '$expect'"; status=1; }
  if [[ $FEATURES == *js-bench* ]] && ! grep -q '^js: done' $out/serial.log; then
    echo "$mode: no 'js: done' line"; status=1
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
