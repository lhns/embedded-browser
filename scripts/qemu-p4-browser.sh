#!/usr/bin/env bash
# The HTTPS test on the P4 in Espressif's QEMU: boot boards/p4-qemu-browser (built by
# scripts/build-firmware.sh with BOARD=p4-qemu-browser, after scripts/tls-test-certs.sh wrote the
# test CA to out/tls, which its sdkconfig adds to the certificate bundle) with QEMU's OpenCores
# Ethernet, serve testpages/ over HTTP (8000) and HTTPS (8443) with an mDNS responder for
# eb-test.local in the container, and require that the dashboard loaded over HTTPS and rendered,
# and that the WebP page showed all its images. Then the firmware runs the JS corpus through the
# script host against scripts/qemu-corpus-server.py (ports 8101-8105); the run needs 0 failed
# and the committed items (dashboard, htmx, petite-vue) passed. Tasmota and esphome are skipped
# unless fetched (tools/js-spike/fetch_corpus.py).
#
#   scripts/qemu-p4-browser.sh [build-out-dir]   default out/p4-qemu-browser-esp32p4
#
# Env: EB_QEMU_IMAGE (default eb-p4-build:ci), OUT_DIR (default out/qemu-p4-browser),
#      TLS_DIR (default out/tls), TIMEOUT (s, default 1200), ICOUNT (e.g. 0: run with
#      -icount shift=0, so guest time counts instructions and the corpus' "busy" figures are
#      instructions: 1 us = 1000).
set -euo pipefail

IMAGE=${EB_QEMU_IMAGE:-eb-p4-build:ci}

if [[ ${1:-} != --inner ]]; then
  ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && { pwd -W 2>/dev/null || pwd; })
  IN=${1:-$ROOT/out/p4-qemu-browser-esp32p4}
  OUT_DIR=${OUT_DIR:-$ROOT/out/qemu-p4-browser}
  mkdir -p "$OUT_DIR" && chmod 777 "$OUT_DIR"
  MSYS_NO_PATHCONV=1 docker run --rm -v "$ROOT":/src:ro -v "$IN":/in:ro -v "$OUT_DIR":/out \
    -v "${TLS_DIR:-$ROOT/out/tls}":/tls:ro -e TIMEOUT="${TIMEOUT:-1200}" -e ICOUNT="${ICOUNT:-}" "$IMAGE" \
    bash /src/scripts/qemu-p4-browser.sh --inner
  exit $?
fi

# ---- inside the container (the P4 build image: riscv32-esp-elf tools, espflash, QEMU) ----
NM=$(command -v riscv32-esp-elf-nm)
# The emulator patches of scripts/qemu-p4-hello-blitz.sh: the ADC constructor and the lazy-FPU trap.
python3 /src/scripts/qemu-patch-adc.py "$NM" /in/firmware.elf /out/firmware.qemu.elf
python3 /src/scripts/qemu-patch-p4-fpu.py "$NM" /out/firmware.qemu.elf /out/firmware.qemu.elf
espflash save-image --chip esp32p4 --merge --flash-size 16mb \
  --bootloader /in/bootloader.bin --partition-table /src/boards/p4-qemu-browser/partitions.csv \
  /out/firmware.qemu.elf /out/flash.bin

python3 -m http.server 8000 --bind 127.0.0.1 --directory /src/testpages >/out/http.log 2>&1 &
HPID=$!
python3 /src/scripts/qemu-tls-servers.py /src/testpages /tls/server.pem /tls/server.key >/out/https.log 2>&1 &
SPID=$!
python3 /src/scripts/qemu-corpus-server.py /src/testpages >/out/corpus-server.log 2>&1 &
CPID=$!
rm -f /out/serial.log
qemu-system-riscv32 -machine esp32p4 ${ICOUNT:+-icount shift=$ICOUNT} -drive file=/out/flash.bin,if=mtd,format=raw \
  -nic user,model=open_eth -nographic -serial file:/out/serial.log -monitor none &
QPID=$!
trap 'kill $QPID $HPID $SPID $CPID 2>/dev/null || true' EXIT
t0=$(date +%s)
for ((i = 0; i < TIMEOUT * 10; i++)); do
  grep -q '^eb: done' /out/serial.log 2>/dev/null && break
  grep -qE 'Guru Meditation|abort\(\) was called|panicked at' /out/serial.log 2>/dev/null && { sleep 3; break; }
  kill -0 $QPID 2>/dev/null || break
  sleep 0.1
done
echo "== p4 https: $(( $(date +%s) - t0 )) s wall-clock"
tr -d '\r' < /out/serial.log | grep -E '^(eb:)|Guru|panic|abort|Backtrace|MEPC|MTVAL|esp_eth|E \(' || true
grep -E '^(https|mdns):' /out/https.log || true
echo "-- corpus server log"; cat /out/corpus-server.log
status=0
tr -d '\r' < /out/serial.log | grep -qxF 'eb: loading https://10.0.2.2:8443/dashboard.html' \
  || { echo "p4 https: the dashboard did not load over HTTPS"; status=1; }
# A render with more than one colour in the sample (the page, not a blank frame).
tr -d '\r' < /out/serial.log | grep -qE '^eb: render .* ([2-9]|[1-9][0-9]+) distinct' \
  || { echo "p4 https: no render of the page"; status=1; }
# testpages/webp.html: nine WebP files (one also a CSS background), decoded by the core on the P4.
tr -d '\r' < /out/serial.log | grep -qE '^eb: images https://10.0.2.2:8443/webp.html: 9 shown, 0 grey' \
  || { echo "p4 https: the WebP page's images were not all shown"; status=1; }
tr -d '\r' < /out/serial.log | grep -qE '^eb: corpus: done, [0-9]+ passed, 0 failed' \
  || { echo "p4 corpus: not done, or an item failed"; status=1; }
# Tasmota and ESPHome are required whenever their scripts were fetched.
items="dashboard htmx petite-vue"
[[ -f /src/testpages/fetched/tasmota/root.js ]] && items="$items tasmota"
[[ -f /src/testpages/fetched/esphome-v1/www.js ]] && items="$items esphome-v1"
for item in $items; do
  tr -d '\r' < /out/serial.log | grep -q "^eb: corpus $item: ok," \
    || { echo "p4 corpus: $item did not pass"; status=1; }
done
exit $status
