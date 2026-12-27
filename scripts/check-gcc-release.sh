#!/usr/bin/env bash
# Fail if an ELF has objects built by the given GCC (roadmap js-defect-s3-gcc-mismatch: QuickJS
# was built with the esp Rust toolchain's GCC, ESP-IDF with its own). Each object's .comment
# names its compiler and the link keeps them; Espressif's prebuilt libraries (Wi-Fi, PHY) may
# name other releases, so the check is against one compiler rather than "only one release".
# Usage: scripts/check-gcc-release.sh <readelf> <firmware.elf> <gcc that must not appear>
set -euo pipefail
readelf=$1 elf=$2 gcc=$3
releases=$("$readelf" -p .comment "$elf" 2>/dev/null | grep -oE 'GCC: \([^)]*\) [0-9][0-9.]*' | sort -u || true)
echo "gcc releases in $(basename "$elf"):"
echo "${releases:-(no .comment)}" | sed 's/^/  /'
ident="GCC: $("$gcc" --version | head -1 | grep -oE '\([^)]*\) [0-9][0-9.]*')"
if grep -qF "$ident" <<<"$releases"; then
  echo "check-gcc-release: $elf has objects built by $gcc ($ident)" >&2
  exit 1
fi
