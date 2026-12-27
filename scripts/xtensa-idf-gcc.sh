#!/usr/bin/env bash
# The C compiler cc-rs uses for QuickJS-ng on the S3 (CC_xtensa_esp32s3_espidf, set by
# scripts/esp-cc-env.sh): ESP-IDF's own xtensa GCC, the one the firmware is built and linked
# with, not the newer one the esp Rust toolchain puts first on PATH (roadmap
# js-defect-s3-gcc-mismatch).
#
# The version is the one ESP-IDF pins (`xtensa-esp-elf` in its tools/tools.json, the checkout of
# $ESP_IDF_VERSION when several are cached). embuild installs ESP-IDF and the toolchain into
# $ESP_IDF_TOOLS_INSTALL_DIR (custom:<dir>) while esp-idf-sys's build script runs, which on a
# cold cache is at the same time as rquickjs-sys's: so wait until the compiler is complete rather
# than fall back to the other release. The result is cached in <dir>/.eb-xtensa-idf-gcc (see resolve).
#
# XTENSA_IDF_GCC_NOWAIT=1: fail at once instead of waiting (esp-cc-env.sh asks for the sysroot).
set -uo pipefail
dir=${ESP_IDF_TOOLS_INSTALL_DIR#custom:}
cache=$dir/.eb-xtensa-idf-gcc
log() { echo "xtensa-idf-gcc: $*" >&2; }

complete() { # the driver runs and has its compiler proper
  [[ -x $1 ]] && "$1" --version >/dev/null 2>&1 && [[ -x $("$1" -print-prog-name=cc1 2>/dev/null) ]]
}

# The tools.json of the ESP-IDF checkout in use; empty if none (or ambiguous).
checkout() {
  local json
  json=$(find "$dir" -maxdepth 6 \( -name .git -o -name components -o -name examples \) -prune -o \
    -path '*/tools/tools.json' -print 2>/dev/null || true)
  if [[ -n ${ESP_IDF_VERSION:-} ]] && grep -qF "$ESP_IDF_VERSION" <<<"$json"; then
    json=$(grep -F "$ESP_IDF_VERSION" <<<"$json")
  fi
  if [[ $(grep -c . <<<"$json") -gt 1 ]]; then
    log "several ESP-IDF checkouts and none for ESP_IDF_VERSION=${ESP_IDF_VERSION:-}: $json"
    return
  fi
  echo "$json"
}

# The xtensa-esp-elf version a tools.json recommends, e.g. esp-14.2.0_20260121.
pinned() {
  python3 - "$1" <<'PY' 2>/dev/null || true
import json, sys
tools = json.load(open(sys.argv[1]))["tools"]
tool = next(t for t in tools if t["name"] == "xtensa-esp-elf")
print(next(v["name"] for v in tool["versions"] if v.get("status") == "recommended"))
PY
}

# Sets `gcc` to the complete compiler, or empty with the reason in `why`. The cache holds
# "<tools.json> <version> <gcc>" and is used only while that tools.json still pins that version
# (an ESP-IDF bump re-resolves) and, if ESP_IDF_VERSION is set, belongs to that checkout.
resolve() {
  local json ver found c_json c_ver c_gcc
  gcc= why=
  if [[ -f $cache ]] && read -r c_json c_ver c_gcc < "$cache" \
    && { [[ -z ${ESP_IDF_VERSION:-} ]] || [[ $c_json == *"$ESP_IDF_VERSION"* ]]; } \
    && [[ -f $c_json && $(pinned "$c_json") == "$c_ver" && $c_gcc == */"$c_ver"/* ]] \
    && complete "$c_gcc"; then
    gcc=$c_gcc
    return
  fi
  json=$(checkout)
  if [[ -z $json ]]; then why="no ESP-IDF checkout with tools/tools.json under $dir yet"; return; fi
  ver=$(pinned "$json")
  if [[ -z $ver ]]; then why="no recommended xtensa-esp-elf in $json"; return; fi
  # The IDF checkouts hold no compilers: skip them (by directory name, not the whole path).
  found=$(find "$dir" -maxdepth 8 \( -name .git -o -name 'esp-idf*' \) -prune -o \
    -path "*/xtensa-esp-elf/$ver/*/bin/xtensa-esp32s3-elf-gcc" -print 2>/dev/null | head -n 1 || true)
  if [[ -z $found ]]; then why="ESP-IDF pins $ver, not installed under $dir yet"; return; fi
  if ! complete "$found"; then why="$found is not complete yet (installing?)"; return; fi
  echo "$json $ver $found" > "$cache.$$" && mv -f "$cache.$$" "$cache"
  gcc=$found
}

resolve
if [[ -z $gcc && -z ${XTENSA_IDF_GCC_NOWAIT:-} ]]; then
  for i in $(seq 180); do
    (( i % 12 == 1 )) && log "waiting (up to 15 min): $why"
    sleep 5
    resolve
    [[ -n $gcc ]] && break
  done
fi
if [[ -z $gcc ]]; then
  log "no ESP-IDF xtensa GCC: $why"
  exit 1
fi
exec "$gcc" "$@"
