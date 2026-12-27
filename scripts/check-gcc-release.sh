#!/usr/bin/env bash
# Check which GCC built an ELF's C (roadmap js-defect-s3-gcc-mismatch: QuickJS was built with
# the esp Rust toolchain's GCC, ESP-IDF with its own). Each object's .comment names its compiler
# and the link keeps them. Fails unless the required GCC is among them and the banned one is not.
# Espressif's prebuilt libraries (Wi-Fi, PHY) name other, older releases, so "only one release"
# would not hold.
# Usage: scripts/check-gcc-release.sh <readelf> <firmware.elf> <required gcc> <banned gcc>
set -euo pipefail
readelf=$1 elf=$2 required=$3 banned=$4
ident() { echo "GCC: $("$1" --version | head -1 | grep -oE '\([^)]*\) [0-9][0-9.]*')"; }
comment=$("$readelf" -p .comment "$elf") || { echo "check-gcc-release: $readelf failed on $elf" >&2; exit 1; }
releases=$(grep -oE 'GCC: \([^)]*\) [0-9][0-9.]*' <<<"$comment" | sort -u || true)
echo "gcc releases in $(basename "$elf"):"
sed 's/^/  /' <<<"$releases"
if [ -z "$releases" ]; then
  echo "check-gcc-release: no GCC named in the .comment of $elf" >&2
  exit 1
fi
want=$(ident "$required") ban=$(ident "$banned")
if ! grep -qF "$want" <<<"$releases"; then
  echo "check-gcc-release: $elf has no objects built by $required ($want)" >&2
  exit 1
fi
if grep -qF "$ban" <<<"$releases"; then
  echo "check-gcc-release: $elf has objects built by $banned ($ban)" >&2
  exit 1
fi
